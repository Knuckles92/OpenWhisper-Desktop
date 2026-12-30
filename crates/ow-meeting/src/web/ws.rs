//! Live Meeting Dashboard WebSocket hub (`/ws`) matching `tools/parity/transcripts/meeting_ws.py`.
//!
//! - Close codes: `4401` (invalid/missing token), `4400` (missing/blank guest name),
//!   `4409` (duplicate active `guest_id`).
//! - `hello` handshake delivers role, snapshot state, recent segments, guest URL,
//!   voice command guide, and connected guests without losing patches around `hello`.
//! - Hardened receive loop: rejects binary frames, oversized frames (>65,536 chars),
//!   malformed JSON, and unauthorized guest actions/undo cleanly.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::engine::{DashboardSession, MeetingEngine};
use crate::state::{ActorType, MeetingState, StatePatchEvent};
use crate::web::auth::{AuthRole, TokenPair, parse_query_last};

/// Maximum text frame length accepted on `/ws` (65,536 Unicode scalar values).
pub const MAX_WS_MESSAGE_CHARS: usize = 65_536;

/// Connected guest presence record broadcast to dashboard clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedGuest {
    pub guest_id: String,
    pub participant_id: String,
    pub name: String,
}

pub(super) fn visible_state(state: &MeetingState, role: AuthRole) -> Value {
    let mut snapshot = json!(state);
    snapshot["spotlight"] = json!(state.spotlight().iter().map(|i| &i.id).collect::<Vec<_>>());
    if role == AuthRole::Guest
        && let Some(fields) = snapshot.as_object_mut()
    {
        fields.remove("custom_reports");
    }
    snapshot
}

pub(super) fn public_live_meeting(state: &MeetingState) -> Value {
    json!({"id":state.meeting_id,"title":state.title,"started_at":state.started_at,"status":state.status})
}

struct GuestEntry {
    guest: ConnectedGuest,
    connections: usize,
}

#[derive(Clone)]
struct Push {
    meeting_id: String,
    host_only: bool,
    text: String,
}

/// Shared WebSocket hub coordinating live dashboard sessions.
pub struct WsHub {
    engine: Arc<MeetingEngine>,
    base_url: Mutex<String>,
    guests: Mutex<HashMap<(String, String), GuestEntry>>,
    slots: tokio::sync::Semaphore,
    rotate_tx: broadcast::Sender<()>,
    push_tx: broadcast::Sender<Push>,
}

impl WsHub {
    #[must_use]
    pub fn new(engine: Arc<MeetingEngine>, base_url: impl Into<String>) -> Self {
        let (rotate_tx, _) = broadcast::channel(16);
        let (push_tx, _) = broadcast::channel(512);
        Self {
            engine,
            base_url: Mutex::new(base_url.into()),
            guests: Mutex::new(HashMap::new()),
            slots: tokio::sync::Semaphore::new(32),
            rotate_tx,
            push_tx,
        }
    }

    pub fn set_base_url(&self, base_url: impl Into<String>) {
        if let Ok(mut g) = self.base_url.lock() {
            *g = base_url.into();
        }
    }

    #[must_use]
    pub fn guest_url(&self) -> String {
        let base = self.base_url.lock().map(|g| g.clone()).unwrap_or_default();
        let guest_tok = self.engine.tokens().map(|(_, g)| g).unwrap_or_default();
        if base.is_empty() || guest_tok.is_empty() {
            String::new()
        } else {
            format!("{}/m/{guest_tok}", base.trim_end_matches('/'))
        }
    }

    /// Broadcast an arbitrary engine push frame (`preview`, `voice_feedback`, `activity`, etc.).
    pub fn broadcast_json(&self, value: &Value) {
        if let Some(id) = self.engine.active_meeting_id() {
            self.push(&id, value);
        }
    }

    fn push(&self, id: &str, value: &Value) {
        let _ = self.push_tx.send(Push {
            meeting_id: id.to_owned(),
            host_only: matches!(
                value["type"].as_str(),
                Some("agent_activity" | "activity" | "custom_report")
            ),
            text: value.to_string(),
        });
    }

    /// Disconnect all existing sockets when capability tokens are rotated (`A30-27`).
    pub fn invalidate_all_sockets(&self) {
        let _ = self.rotate_tx.send(());
    }

    #[must_use]
    pub fn connected_guests(&self) -> Vec<ConnectedGuest> {
        self.engine
            .active_meeting_id()
            .map(|id| self.guests_for(&id))
            .unwrap_or_default()
    }

    pub(super) fn guests_for(&self, id: &str) -> Vec<ConnectedGuest> {
        let guests = self
            .guests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guests
            .iter()
            .filter(|((meeting, _), entry)| meeting == id && entry.connections > 0)
            .map(|(_, entry)| entry.guest.clone())
            .collect()
    }

    fn join(
        &self,
        live: &DashboardSession,
        gid: &str,
        name: String,
    ) -> Result<String, (u16, &'static str)> {
        let mut guests = self
            .guests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guests.retain(|(id, _), entry| id == &live.id || entry.connections > 0);
        let key = (live.id.clone(), gid.to_owned());
        if let Some(entry) = guests.get_mut(&key) {
            if entry.guest.name == name {
                entry.connections += 1;
                return Ok(entry.guest.participant_id.clone());
            }
            if entry.connections > 0 {
                return Err((4409, "guest_id_conflict"));
            }
        }
        let participant = MeetingEngine::add_guest_to(&live.store, &name)
            .map_err(|_| (4400, "guest_rejected"))?;
        guests.insert(
            key,
            GuestEntry {
                guest: ConnectedGuest {
                    guest_id: gid.to_owned(),
                    participant_id: participant.id.clone(),
                    name,
                },
                connections: 1,
            },
        );
        Ok(participant.id)
    }

    fn presence(&self, live: &DashboardSession, actor: &str, event: &str) {
        let participant = live
            .store
            .snapshot()
            .participants
            .into_iter()
            .find(|p| p.id == actor);
        self.push(&live.id, &json!({
            "type":"presence", "event":event, "participant":participant, "guests":self.guests_for(&live.id)
        }));
    }

    /// Handle one upgraded WebSocket connection for `/ws`.
    pub async fn handle_socket(self: Arc<Self>, mut socket: WebSocket, raw_query: Option<String>) {
        let mut rotate_rx = self.rotate_tx.subscribe();
        let Some(live) = self.engine.dashboard_session() else {
            let _ = close_with(&mut socket, 4401, "no_active_meeting").await;
            return;
        };
        let presented = parse_query_last(raw_query.as_deref(), "token").unwrap_or_default();
        let Some(role) = TokenPair::authenticate_pair(&live.host, &live.guest, &presented) else {
            let _ = close_with(&mut socket, 4401, "invalid_token").await;
            return;
        };

        let Ok(_slot) = self.slots.try_acquire() else {
            let _ = close_with(&mut socket, 4429, "too_many_connections").await;
            return;
        };
        // Guest admission checks (`4400` missing/blank name, `4409` conflicting duplicate guest_id).
        let mut guest_session_id: Option<String> = None;
        let mut actor_id: String;
        let actor_type = match role {
            AuthRole::Host => {
                actor_id = "host".to_owned();
                ActorType::Host
            }
            AuthRole::Guest => {
                let raw_name = parse_query_last(raw_query.as_deref(), "name").unwrap_or_default();
                let name: String = raw_name.trim().chars().take(80).collect();
                if name.is_empty() {
                    let _ = close_with(&mut socket, 4400, "guest_name_required").await;
                    return;
                }
                let gid = parse_query_last(raw_query.as_deref(), "guest_id")
                    .map(|s| s.trim().to_owned())
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 64
                            && s.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    })
                    .unwrap_or_else(|| format!("g_{}", &Uuid::new_v4().simple().to_string()[..8]));

                actor_id = match self.join(&live, &gid, name) {
                    Ok(actor_id) => actor_id,
                    Err((code, reason)) => {
                        let _ = close_with(&mut socket, code, reason).await;
                        return;
                    }
                };
                guest_session_id = Some(gid);
                ActorType::Guest
            }
        };

        let store = &live.store;
        // Subscribe BEFORE taking the snapshot so no state patch is lost around `hello` (`A30-30`).
        let mut patch_rx = store.subscribe();
        let mut push_rx = self.push_tx.subscribe();
        let mut previews = live.captions.subscribe();
        let mut voice_hints = live.captions.subscribe_voice();
        let mut last_previews = previews.borrow_and_update().clone();

        let (state, segments, mut transcript_rx) = store.dashboard_snapshot(200);
        let hello_seq = state.seq;
        if role == AuthRole::Host
            && let Some(me) = state
                .participants
                .iter()
                .find(|p| p.kind == crate::state::ParticipantKind::Me)
        {
            actor_id.clone_from(&me.id);
        }
        let base = self.base_url.lock().map(|b| b.clone()).unwrap_or_default();
        let guest_url = format!("{}/m/{}", base.trim_end_matches('/'), live.guest);
        let guide = live.voice_guide();
        let mut hello = json!({
            "type":"hello", "role":role.as_str(), "participant_id":actor_id, "seq":hello_seq,
            "meeting_id":live.id, "meeting":public_live_meeting(&state),
            "state":visible_state(&state, role), "segments":segments,
            "guest_url":(role == AuthRole::Host).then_some(&guest_url),
            "urls":{"guest":guest_url}, "voice_commands":guide, "voice_command_guide":guide,
            "guests":self.guests_for(&live.id),
        });
        let mut activity = if role == AuthRole::Host {
            let (recent, events) = live.activity.subscribe();
            hello["agent_activity"] = json!(recent);
            Some(events)
        } else {
            None
        };
        hello["speech_previews"] = json!(last_previews.iter().flatten().collect::<Vec<_>>());
        hello["status"] = self.engine.dashboard_status(&live, &state);
        let mut last_capture = hello["status"]["capture"].clone();
        if !self
            .engine
            .dashboard_session()
            .is_some_and(|s| s.host == live.host)
        {
            self.cleanup_guest(&live, guest_session_id.as_deref());
            let _ = close_with(&mut socket, 4401, "meeting_expired").await;
            return;
        }
        let (mut ws_tx, mut ws_rx) = socket.split();
        if ws_tx
            .send(Message::Text(hello.to_string().into()))
            .await
            .is_err()
        {
            self.cleanup_guest(&live, guest_session_id.as_deref());
            return;
        }

        // Notify peers of updated guest presence when a guest joins.
        if guest_session_id.is_some() {
            self.presence(&live, &actor_id, "joined");
        }

        let mut last_seq = hello_seq;
        let mut last_status = state.status;
        let mut overloaded = false;
        let mut monitor = tokio::time::interval(std::time::Duration::from_secs(1));
        monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        'socket: loop {
            tokio::select! {
                hint = voice_hints.recv() => {
                    if let Ok(feedback) = hint {
                        let mut frame = json!(feedback);
                        frame["type"] = json!("voice_feedback");
                        frame["transient"] = json!(true);
                        if ws_tx.send(Message::Text(frame.to_string().into())).await.is_err() {break;}
                    }
                }
                changed = previews.changed() => {
                    if changed.is_err() {break;}
                    let latest=previews.borrow_and_update().clone();
                    for (old,new) in last_previews.iter().zip(&latest) {
                        if new==old {continue;}
                        let Some(caption) = new else {continue;};
                        let mut frame=json!(caption);
                        frame["type"]=json!("speech_preview");
                        if ws_tx.send(Message::Text(frame.to_string().into())).await.is_err() {
                            break 'socket;
                        }
                    }
                    last_previews=latest;
                }
                event=async {
                    match &mut activity {
                        Some(rx)=>rx.recv().await,
                        None=>std::future::pending().await,
                    }
                } => {
                    if let Ok(tick)=event {
                        let mut frame=json!(tick);
                        frame["type"]=json!("agent_activity");
                        if ws_tx.send(Message::Text(frame.to_string().into())).await.is_err() {break;}
                    }
                }
                _=monitor.tick() => {
                    if let Some(current)=self.engine.capture_status(&live.id) {
                        let capture=json!(current);
                        if capture!=last_capture {
                            last_capture=capture;
                            let frame=json!({"type":"status","capture":last_capture});
                            if ws_tx.send(Message::Text(frame.to_string().into())).await.is_err() {break;}
                        }
                    }
                    let count=live.captions.backlog();
                    if (count >= 3) != overloaded {
                        overloaded=count>=3;
                        let frame=json!({"type":"status","speech":{"outstanding":count,"overloaded":overloaded}});
                        if ws_tx.send(Message::Text(frame.to_string().into())).await.is_err() {break;}
                    }
                }
                _ = rotate_rx.recv() => {
                    let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                        code: 4401,
                        reason: "token_rotated".into(),
                    }))).await;
                    break;
                }
                patch_res = patch_rx.recv() => {
                    let Ok(ev) = patch_res else {
                        let _ = ws_tx.send(Message::Close(Some(CloseFrame {code:4409,reason:"resync".into()}))).await;
                        break;
                    };
                    if ev.seq <= last_seq {continue;}
                    last_seq=ev.seq;
                    if let Some(frame) = format_patch_frame(&ev, role)
                        && ws_tx.send(Message::Text(frame.into())).await.is_err() {
                        break;
                    }
                    if ev.state.status!=last_status || ev.results.iter().any(|r| r.op=="runtime_update") {
                        last_status.clone_from(&ev.state.status);
                        let status=self.engine.dashboard_status(&live,&ev.state);
                        last_capture=status["capture"].clone();
                        if ws_tx.send(Message::Text(status.to_string().into())).await.is_err() {break;}
                    }
                    for r in &ev.results {
                        if r.ok && r.op=="voice_feedback"
                            && let Some(mut fb) = r.effect.as_ref().and_then(|e|e.get("voice_feedback")).filter(|e|e.is_object()).cloned() {
                            fb["type"]=json!("voice_feedback");
                            fb["seq"]=json!(ev.seq);
                            if ws_tx.send(Message::Text(fb.to_string().into())).await.is_err() {break 'socket;}
                        }
                    }
                    if matches!(ev.state.status.as_str(), "ended" | "failed" | "needs_recovery") {
                        let frame = json!({"type":"meeting_ended", "status":ev.state.status, "meeting_id":live.id});
                        let _ = ws_tx.send(Message::Text(frame.to_string().into())).await;
                        let _ = ws_tx.send(Message::Close(Some(CloseFrame {code:1000, reason:"meeting_ended".into()}))).await;
                        break;
                    }
                }
                batch = transcript_rx.recv() => {
                    let Ok(batch) = batch else {
                        // Reconnect for a fresh snapshot if a slow client missed a batch.
                        let _ = ws_tx.send(Message::Close(None)).await;
                        break;
                    };
                    let Ok(frame) = serde_json::to_string(batch.as_ref()) else {break;};
                    if ws_tx.send(Message::Text(frame.into())).await.is_err() {break;}
                }
                push_res = push_rx.recv() => {
                    if let Ok(push) = push_res
                        && push.meeting_id == live.id
                        && (role == AuthRole::Host || !push.host_only)
                        && ws_tx.send(Message::Text(push.text.into())).await.is_err()
                    {
                        break;
                    }
                }
                incoming = ws_rx.next() => {
                    match incoming {
                        None => break,
                        Some(Err(_)) => break,
                        Some(Ok(Message::Close(_))) => break,
                        Some(Ok(Message::Ping(p))) => {
                            let _ = ws_tx.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Binary(_))) => {
                            let err = json!({
                                "type": "error",
                                "error": "binary_frames_not_supported"
                            });
                            let _ = ws_tx.send(Message::Text(err.to_string().into())).await;
                        }
                        Some(Ok(Message::Text(text))) => {
                            let reply = self.handle_client_text(
                                &text,
                                &live,
                                role,
                                actor_type,
                                &actor_id,
                            );
                            if let Some(val) = reply
                                && ws_tx.send(Message::Text(val.to_string().into())).await.is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }

        self.cleanup_guest(&live, guest_session_id.as_deref());
    }

    fn cleanup_guest(&self, live: &DashboardSession, guest_id: Option<&str>) {
        let Some(gid) = guest_id else {
            return;
        };
        let mut guests = self
            .guests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guests.get_mut(&(live.id.clone(), gid.to_owned())) {
            entry.connections = entry.connections.saturating_sub(1);
            if entry.connections == 0 {
                let actor = entry.guest.participant_id.clone();
                drop(guests);
                self.presence(live, &actor, "left");
            }
        }
    }

    fn handle_client_text(
        &self,
        raw: &str,
        live: &DashboardSession,
        role: AuthRole,
        actor_type: ActorType,
        actor_id: &str,
    ) -> Option<Value> {
        if raw.chars().count() > MAX_WS_MESSAGE_CHARS {
            return Some(json!({
                "type": "error",
                "error": "message_too_large"
            }));
        }
        let parsed: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => {
                return Some(json!({
                    "type": "error",
                    "error": "invalid_json"
                }));
            }
        };
        let Some(obj) = parsed.as_object() else {
            return Some(json!({
                "type": "error",
                "error": "message_not_object"
            }));
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            return Some(json!({
                "type": "error",
                "error": "missing_type"
            }));
        };

        let client_action_id = obj.get("client_action_id").cloned().unwrap_or(Value::Null);

        match msg_type {
            "ping" => Some(json!({ "type": "pong" })),
            "action" => {
                let Some(op) = obj.get("op").filter(|v| v.is_object()).cloned() else {
                    return Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": false,
                        "error": "op_must_be_object"
                    }));
                };
                match self
                    .engine
                    .apply_action_for(Some(live), actor_type, Some(actor_id), op)
                {
                    Ok(results) => {
                        let ok = results.iter().any(|r| r.ok);
                        Some(json!({
                            "type": "action_result",
                            "client_action_id": client_action_id,
                            "ok": ok,
                            "results": results,
                        }))
                    }
                    Err(err) => Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": false,
                        "error": err.to_string(),
                    })),
                }
            }
            "undo" => {
                if role != AuthRole::Host {
                    return Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": false,
                        "error": "host_required",
                    }));
                }
                let Some(seq) = obj.get("seq").and_then(Value::as_u64) else {
                    return Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": false,
                        "error": "invalid_seq",
                    }));
                };
                match self.engine.undo_for(Some(live), seq, Some(actor_id)) {
                    Ok(res) => Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": res.ok,
                        "result": res,
                    })),
                    Err(err) => Some(json!({
                        "type": "action_result",
                        "client_action_id": client_action_id,
                        "ok": false,
                        "error": err.to_string(),
                    })),
                }
            }
            _ => Some(json!({
                "type": "error",
                "error": "unknown_message_type"
            })),
        }
    }
}

fn format_patch_frame(ev: &StatePatchEvent, role: AuthRole) -> Option<String> {
    // A report can include private source material in the request, result AND state.
    let visible = |name: &str| role == AuthRole::Host || !name.ends_with("_custom_report");
    let ops: Vec<_> = ev
        .ops
        .iter()
        .filter(|op| visible(op["op"].as_str().unwrap_or("")))
        .collect();
    let results: Vec<_> = ev.results.iter().filter(|r| visible(&r.op)).collect();
    if ops.is_empty() && results.is_empty() && (!ev.ops.is_empty() || !ev.results.is_empty()) {
        return None;
    }
    Some(
        json!({
            "type": "patch",
            "seq": ev.seq,
            "actor_type": ev.actor_type.as_str(),
            "actor_id": ev.actor_id,
            "ops": ops,
            "results": results,
            "state": visible_state(&ev.state, role),
            "timestamp": ev.timestamp,
        })
        .to_string(),
    )
}

async fn close_with(
    socket: &mut WebSocket,
    code: u16,
    reason: &'static str,
) -> Result<(), axum::Error> {
    socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await
}
