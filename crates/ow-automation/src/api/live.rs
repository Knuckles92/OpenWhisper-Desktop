//! Live API routes and Server-Sent Events (`/v1/events`) stream (`services/automation/api.py`).

use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use ow_core::{EventsGapReason, JobSource};
use serde_json::{Value, json};

use crate::api::auth::{CHANNEL_CLIENT_NAME, parse_client_header};
use crate::api::errors::{ApiError, apply_security_headers};
use crate::api::router::ApiState;
use crate::hooks::event_bus::{
    BusEvent, EVENTS_GAP_TYPE, LABEL_CLAUDE_CHANNEL, LABEL_SSE, is_public_event_type,
};
use crate::hooks::models::{FILTER_TIMEOUT_DEFAULT_MS, FilterStage};
use crate::permissions::{Permission, describe_permissions, require_permission};

pub const MAX_ACTION_TEXT_CHARS: usize = 20_000;
pub const MAX_NOTICE_TEXT_CHARS: usize = 500;
pub const MAX_NOTICE_TITLE_CHARS: usize = 100;
pub const MAX_ID_CHARS: usize = 64;
pub const MAX_URL_CHARS: usize = 2048;
pub const MAX_RUN_BODY_BYTES: usize = 256 * 1024;
pub const MAX_SMALL_BODY_BYTES: usize = 16 * 1024;
pub const DEFAULT_SSE_PING_INTERVAL: Duration = Duration::from_secs(15);

/// Parse `?types=a,b` into a validated set of public event types (rejecting `events.gap` and unknowns).
pub fn parse_event_types(raw: Option<&str>) -> Result<Option<HashSet<String>>, ApiError> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    if raw_str.chars().count() > 2000 {
        return Err(ApiError::default_invalid_parameters());
    }
    let names: Vec<&str> = raw_str
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    for name in &names {
        if *name == EVENTS_GAP_TYPE || !is_public_event_type(name) {
            return Err(ApiError::invalid_parameters(
                "types names an event type OpenWhisper doesn't publish.",
            ));
        }
    }
    Ok(Some(names.into_iter().map(str::to_owned).collect()))
}

/// Parse `Last-Event-ID` header into a sequence number.
pub fn parse_last_event_id(headers: &HeaderMap) -> Result<Option<u64>, ApiError> {
    let Some(raw) = headers.get("last-event-id") else {
        return Ok(None);
    };
    let s = raw
        .to_str()
        .map_err(|_| ApiError::default_invalid_parameters())?;
    if s.chars().count() > 64 {
        return Err(ApiError::default_invalid_parameters());
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 18 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::invalid_parameters(
            "Last-Event-ID must be the id of an event from this stream.",
        ));
    }
    trimmed.parse::<u64>().map(Some).map_err(|_| {
        ApiError::invalid_parameters("Last-Event-ID must be the id of an event from this stream.")
    })
}

/// Format one SSE frame (`id:/event:/data:` or without `id:` for synthetic `events.gap`).
#[must_use]
pub fn format_sse_frame(event: &BusEvent, with_id: bool) -> String {
    let data = event
        .to_wire_json()
        .unwrap_or_else(|_| "{}".to_owned())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    if with_id {
        format!(
            "id: {}\nevent: {}\ndata: {}\n\n",
            event.seq, event.event_type, data
        )
    } else {
        format!("event: {}\ndata: {}\n\n", event.event_type, data)
    }
}

fn read_json_object(
    headers: &HeaderMap,
    body: &Bytes,
    limit: usize,
) -> Result<serde_json::Map<String, Value>, ApiError> {
    if let Some(cl) = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok())
        && let Ok(declared) = cl.trim().parse::<usize>()
        && declared > limit
    {
        return Err(ApiError::request_too_large());
    }
    if body.len() > limit {
        return Err(ApiError::request_too_large());
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    let text = std::str::from_utf8(body)
        .map_err(|_| ApiError::invalid_parameters("The request body must be a JSON object."))?;
    let val: Value = serde_json::from_str(text)
        .map_err(|_| ApiError::invalid_parameters("The request body must be a JSON object."))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(ApiError::invalid_parameters(
            "The request body must be a JSON object.",
        )),
    }
}

fn require_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    required: bool,
    max_chars: usize,
) -> Result<String, ApiError> {
    match obj.get(key) {
        None | Some(Value::Null) if !required => Ok(String::new()),
        Some(Value::String(s)) => {
            let count = s.chars().count();
            if (required && count == 0) || count > max_chars {
                let msg = if required {
                    format!("{key} must be text of 1 to {max_chars} characters.")
                } else {
                    format!("{key} must be text of at most {max_chars} characters.")
                };
                return Err(ApiError::invalid_parameters(msg));
            }
            Ok(s.clone())
        }
        _ => {
            let msg = if required {
                format!("{key} must be text of 1 to {max_chars} characters.")
            } else {
                format!("{key} must be text of at most {max_chars} characters.")
            };
            Err(ApiError::invalid_parameters(msg))
        }
    }
}

fn check_id_len(id: &str) -> Result<(), ApiError> {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return Err(ApiError::default_invalid_parameters());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Live API Handlers
// ---------------------------------------------------------------------------

/// `GET /v1/live/state`
pub async fn get_live_state(State(state): State<Arc<ApiState>>) -> Result<Json<Value>, ApiError> {
    let current = state.control.live_state()?;
    let settings = state.control.get_settings();
    let mut val = serde_json::to_value(current).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "permissions".to_owned(),
            json!(describe_permissions(&settings)),
        );
        obj.insert(
            "listeners".to_owned(),
            json!({
                "events": state.bus.subscriber_count(Some(LABEL_SSE)),
                "claude_channel": state.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)),
            }),
        );
    }
    Ok(Json(val))
}

/// `GET /v1/events` — Server-Sent Events stream with `retry: 2000`, replay, gap detection, and 15s `: ping`.
pub async fn stream_events(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> Result<Response, ApiError> {
    let wanted = parse_event_types(params.get("types").map(String::as_str))?;
    let last_event_id = parse_last_event_id(&headers)?;
    let client_name = parse_client_header(&headers)?;

    let since_param = match params.get("since") {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ApiError::default_invalid_parameters());
            }
            let n = trimmed
                .parse::<u64>()
                .map_err(|_| ApiError::default_invalid_parameters())?;
            Some(n)
        }
        None => None,
    };

    let settings = state.control.get_settings();
    require_permission(&settings, Permission::LiveEvents)?;

    let label = if client_name.as_deref() == Some(CHANNEL_CLIENT_NAME) {
        LABEL_CLAUDE_CHANNEL
    } else {
        LABEL_SSE
    };

    // Subscribe BEFORE reading the replay buffer so no event falls between replay and live stream.
    let subscription = state.bus.subscribe(wanted.clone(), label);

    let last_seq = state.bus.last_seq();
    let replay_from = last_event_id.or(since_param).unwrap_or(last_seq);
    let (replayed, gap) = state.bus.since(replay_from, wanted.as_ref());
    let from_other_session = replay_from > last_seq;

    let mut initial_frames: Vec<String> = Vec::with_capacity(replayed.len() + 2);
    initial_frames.push("retry: 2000\n\n".to_owned());
    if let Some(reason) = gap {
        let missed = if from_other_session {
            1
        } else {
            replay_from.saturating_add(1)
        };
        initial_frames.push(format_sse_frame(&BusEvent::gap(missed, reason), false));
    }
    let mut position = if from_other_session { 0 } else { replay_from };
    for ev in replayed {
        position = position.max(ev.seq);
        initial_frames.push(format_sse_frame(&ev, true));
    }

    let ping_interval = state.config.sse_ping_interval;
    let close_after_replay = state.config.sse_close_after_replay;
    let control = Arc::clone(&state.control);

    let body_stream = stream::unfold(
        (
            initial_frames.into_iter(),
            subscription,
            position,
            close_after_replay,
            false,
            tokio::time::interval_at(tokio::time::Instant::now() + ping_interval, ping_interval),
            control,
        ),
        |(mut init_iter, mut sub, mut pos, close_once, done, mut ping_tick, ctrl)| async move {
            if done {
                return None;
            }
            if let Some(frame) = init_iter.next() {
                return Some((
                    Ok::<Bytes, Infallible>(Bytes::from(frame)),
                    (init_iter, sub, pos, close_once, false, ping_tick, ctrl),
                ));
            }
            if close_once {
                return None;
            }

            loop {
                tokio::select! {
                    _ = ping_tick.tick() => {
                        let current_settings = ctrl.get_settings();
                        if require_permission(&current_settings, Permission::LiveEvents).is_err() {
                            return None;
                        }
                        return Some((
                            Ok::<Bytes, Infallible>(Bytes::from_static(b": ping\n\n")),
                            (init_iter, sub, pos, close_once, false, ping_tick, ctrl),
                        ));
                    }
                    next_ev = sub.recv() => {
                        match next_ev {
                            Ok(Some(ev)) => {
                                if ev.seq > pos {
                                    pos = ev.seq;
                                    let frame = format_sse_frame(&ev, true);
                                    return Some((
                                        Ok::<Bytes, Infallible>(Bytes::from(frame)),
                                        (init_iter, sub, pos, close_once, false, ping_tick, ctrl),
                                    ));
                                }
                            }
                            Ok(None) => return None,
                            Err(_) => {
                                let frame = format_sse_frame(
                                    &BusEvent::gap(pos.saturating_add(1), EventsGapReason::Slow),
                                    false,
                                );
                                return Some((
                                    Ok::<Bytes, Infallible>(Bytes::from(frame)),
                                    (init_iter, sub, pos, close_once, true, ping_tick, ctrl),
                                ));
                            }
                        }
                    }
                }
            }
        },
    );

    let mut resp = Response::new(axum::body::Body::from_stream(body_stream));
    *resp.status_mut() = StatusCode::OK;
    apply_security_headers(resp.headers_mut());
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    resp.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(resp)
}

/// `GET /v1/actions`
pub async fn list_actions(State(state): State<Arc<ApiState>>) -> Result<Json<Value>, ApiError> {
    let actions = state.control.list_actions()?;
    Ok(Json(json!({ "actions": actions })))
}

/// `POST /v1/actions/{action_id}/run`
pub async fn run_action(
    State(state): State<Arc<ApiState>>,
    Path(action_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    check_id_len(&action_id)?;
    let obj = read_json_object(&headers, &body, MAX_RUN_BODY_BYTES)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::RunActions)?;
    let text = require_string(&obj, "text", true, MAX_ACTION_TEXT_CHARS)?;
    let job_id = state
        .control
        .run_action(&action_id, &text, JobSource::Api)?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "job_id": job_id }))).into_response())
}

/// `POST /v1/recording/start`
pub async fn start_recording(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let obj = read_json_object(&headers, &body, MAX_SMALL_BODY_BYTES)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::ControlRecording)?;
    let action_id = require_string(&obj, "action_id", false, MAX_ID_CHARS)?;
    let opt = if action_id.is_empty() {
        None
    } else {
        Some(action_id.as_str())
    };
    let job_id = state.control.start_dictation(opt, JobSource::Api)?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "job_id": job_id }))).into_response())
}

/// `POST /v1/recording/stop`
pub async fn stop_recording(State(state): State<Arc<ApiState>>) -> Result<Response, ApiError> {
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::ControlRecording)?;
    state.control.stop_dictation()?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

/// `POST /v1/recording/cancel`
pub async fn cancel_recording(State(state): State<Arc<ApiState>>) -> Result<Response, ApiError> {
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::ControlRecording)?;
    state.control.cancel()?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

/// `POST /v1/filters`
pub async fn create_filter_lease(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let obj = read_json_object(&headers, &body, MAX_SMALL_BODY_BYTES)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::TextFilters)?;
    let url = require_string(&obj, "url", true, MAX_URL_CHARS)?;
    let stage_raw = require_string(&obj, "stage", true, MAX_ID_CHARS)?;
    let stage = FilterStage::parse(&stage_raw)?;
    let timeout_ms = match obj.get("timeout_ms") {
        None | Some(Value::Null) => FILTER_TIMEOUT_DEFAULT_MS,
        Some(Value::Number(n)) => {
            let Some(i) = n.as_u64() else {
                return Err(ApiError::invalid_parameters(
                    "timeout_ms must be a whole number of milliseconds.",
                ));
            };
            u32::try_from(i).unwrap_or(u32::MAX)
        }
        _ => {
            return Err(ApiError::invalid_parameters(
                "timeout_ms must be a whole number of milliseconds.",
            ));
        }
    };
    let lease = state.leases.register_lease(&url, stage, timeout_ms, None)?;
    Ok((StatusCode::CREATED, Json(lease)).into_response())
}

/// `POST /v1/filters/{lease_id}/renew`
pub async fn renew_filter_lease(
    State(state): State<Arc<ApiState>>,
    Path(lease_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    check_id_len(&lease_id)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::TextFilters)?;
    let lease = state.leases.renew_lease(&lease_id)?;
    Ok(Json(
        serde_json::to_value(lease).unwrap_or_else(|_| json!({})),
    ))
}

/// `DELETE /v1/filters/{lease_id}`
pub async fn delete_filter_lease(
    State(state): State<Arc<ApiState>>,
    Path(lease_id): Path<String>,
) -> Result<Response, ApiError> {
    check_id_len(&lease_id)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::TextFilters)?;
    if !state.leases.drop_lease(&lease_id) {
        return Err(ApiError::not_found("That filter lease has expired."));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /v1/notify`
pub async fn post_notify(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let obj = read_json_object(&headers, &body, MAX_SMALL_BODY_BYTES)?;
    let settings = state.control.get_settings();
    require_permission(&settings, Permission::RunActions)?;
    let text = require_string(&obj, "text", true, MAX_NOTICE_TEXT_CHARS)?;
    let title = require_string(&obj, "title", false, MAX_NOTICE_TITLE_CHARS)?;
    if text.trim().is_empty() {
        return Err(ApiError::invalid_parameters(format!(
            "text must be text of 1 to {MAX_NOTICE_TEXT_CHARS} characters."
        )));
    }
    let opt_title = if title.is_empty() {
        None
    } else {
        Some(title.as_str())
    };
    state.control.notify(&text, opt_title)?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}
