//! The HTTP counterparts of the desktop tools in services/automation/api.py.
//! Only these operations are available over REST. MCP and REST share their
//! argument schemas, permission switches, and the desktop control port.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Map, Value, json};

use super::live::{MAX_RUN_BODY_BYTES, MAX_SMALL_BODY_BYTES, read_json_object};
use super::{ApiError, ApiState};
use crate::mcp::app_tools::{check_arguments, find_app_tool};
use crate::permissions::require_permission;

const READS: &[(&str, &str)] = &[
    ("/v1/meetings/live", "get_meeting_live_state"),
    ("/v1/meetings/live/state", "get_meeting_dashboard_state"),
    (
        "/v1/meetings/intelligence/context",
        "get_meeting_intelligence_context",
    ),
    ("/v1/walkthroughs", "list_walkthroughs"),
    ("/v1/walkthroughs/{ref}", "get_walkthrough"),
];

const WRITES: &[(&str, &str, StatusCode)] = &[
    ("/v1/meetings/start", "start_meeting", StatusCode::ACCEPTED),
    ("/v1/meetings/pause", "pause_meeting", StatusCode::ACCEPTED),
    (
        "/v1/meetings/resume",
        "resume_meeting",
        StatusCode::ACCEPTED,
    ),
    ("/v1/meetings/end", "end_meeting", StatusCode::ACCEPTED),
    (
        "/v1/meetings/live/update",
        "update_live_meeting",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/live/cards",
        "manage_meeting_card_item",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/live/questions",
        "manage_meeting_question",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/live/transcript",
        "update_meeting_transcript_or_speaker",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/live/notes/request",
        "request_meeting_note_adjustment",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/live/reports",
        "request_meeting_custom_report",
        StatusCode::ACCEPTED,
    ),
    (
        "/v1/meetings/live/undo",
        "undo_live_meeting_action",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/intelligence/patch",
        "patch_meeting_state",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/intelligence/activity",
        "report_meeting_agent_activity",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/intelligence/notes/complete",
        "complete_meeting_note_adjustment",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/intelligence/finalize",
        "complete_meeting_finalization",
        StatusCode::OK,
    ),
    (
        "/v1/meetings/intelligence/reports/submit",
        "submit_meeting_custom_report",
        StatusCode::OK,
    ),
    (
        "/v1/walkthroughs/start",
        "start_walkthrough",
        StatusCode::ACCEPTED,
    ),
    (
        "/v1/walkthroughs/snap",
        "snap_walkthrough",
        StatusCode::ACCEPTED,
    ),
    (
        "/v1/walkthroughs/finish",
        "finish_walkthrough",
        StatusCode::ACCEPTED,
    ),
    (
        "/v1/walkthroughs/cancel",
        "cancel_walkthrough",
        StatusCode::ACCEPTED,
    ),
    ("/v1/window", "control_window", StatusCode::OK),
];

pub(super) fn describe(paths: &mut Map<String, Value>) {
    for &(path, name) in READS {
        paths.insert(path.into(), json!({"get": {"operationId": name}}));
    }
    for &(path, name, _) in WRITES {
        paths.insert(path.into(), json!({"post": {"operationId": name}}));
    }
}

pub(super) fn is_post(path: &str) -> bool {
    WRITES.iter().any(|&(route, _, _)| path == route)
}

pub(super) fn mount(mut router: Router<Arc<ApiState>>) -> Router<Arc<ApiState>> {
    for &(path, name) in READS {
        router = router.route(
            path,
            get(
                move |State(state): State<Arc<ApiState>>,
                      Path(params): Path<BTreeMap<String, String>>,
                      Query(query): Query<BTreeMap<String, String>>| async move {
                    let mut args = query_args(query)?;
                    if let Some(reference) = params.get("ref") {
                        args.insert("ref".into(), json!(reference));
                    }
                    dispatch(state, name, args, StatusCode::OK).await
                },
            ),
        );
    }
    for &(path, name, status) in WRITES {
        router = router.route(path, post(move |
            State(state): State<Arc<ApiState>>,
            headers: HeaderMap, body: Bytes,
        | async move {
            let max_bytes = match name {
                "patch_meeting_state" | "control_window" => MAX_RUN_BODY_BYTES,
                "submit_meeting_custom_report" => 128 * 1024,
                _ => MAX_SMALL_BODY_BYTES,
            };
            let args = read_json_object(&headers, &body, max_bytes)?;
            dispatch(state, name, args, status).await
        }));
    }
    router
}

fn query_args(query: BTreeMap<String, String>) -> Result<Map<String, Value>, ApiError> {
    let mut args = Map::new();
    for (key, raw) in query {
        let value = match key.as_str() {
            "limit" | "include_recent_context" => raw.parse::<i64>().ok().map(Value::from),
            "after_start_s" => raw
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Value::from),
            "spoken" | "include_images" => match raw.to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" | "1" | "t" | "y" => Some(Value::Bool(true)),
                "false" | "no" | "off" | "0" | "f" | "n" => Some(Value::Bool(false)),
                _ => None,
            },
            "meeting_id" | "since_segment_id" if raw.is_empty() => Some(Value::Null),
            _ => Some(Value::String(raw)),
        }
        .ok_or_else(ApiError::default_invalid_parameters)?;
        args.insert(key, value);
    }
    Ok(args)
}

async fn dispatch(
    state: Arc<ApiState>,
    name: &'static str,
    args: Map<String, Value>,
    status: StatusCode,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let tool =
        find_app_tool(name).ok_or_else(|| ApiError::unavailable("Unknown desktop operation."))?;
    // Desktop commands may wait for a confirmation, a disk read or an ASR
    // task. Leave the HTTP runtime available for the corresponding replies.
    let result = tokio::task::spawn_blocking(move || -> Result<Value, ApiError> {
        if let Some(permission) = tool.permission {
            require_permission(&state.control.get_settings(), permission)?;
        }
        let checked =
            check_arguments(tool, &Value::Object(args)).map_err(ApiError::invalid_parameters)?;
        Ok(state.control.call_app_tool(name, &checked)?)
    })
    .await
    .map_err(|_| ApiError::unavailable("Desktop operation interrupted."))??;
    Ok((status, Json(result)))
}
