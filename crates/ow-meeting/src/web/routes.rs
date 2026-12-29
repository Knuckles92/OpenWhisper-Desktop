//! Embedded Meeting Dashboard REST routes (`axum`) matching `tools/parity/transcripts/meeting_api.py`
//! and enforcing all `a30-*` privacy contracts.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as AxumPath, RawQuery, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ow_ai::judge::{FastJudge, LocalJudgePurpose, require_local_judge};
use ow_core::{AppSettings, InsightReviewSensitivity};
use ow_db::MeetingsRepository;
use ow_engine::CancellationToken;
use serde_json::{Value, json};

use crate::agent::loop_runner::MeetingAgentCore;
use crate::agent::tools::{DisabledReadSources, ReadSourceProvider};
use crate::capture::remove_spool_dir;
use crate::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest,
    MeetingConsentGate, automatic_speaker_pass_refusal,
};
use crate::engine::{DashboardSession, MeetingEngine, NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG};
use crate::export::{ExportFormat, export_meeting};
use crate::intel::recall::MeetingRecallService;
use crate::intel::reports::{CustomReportRunner, MAX_REPORT_REQUEST_CHARS};
use crate::intel::review::InsightReviewer;
use crate::intel::voice::voice_command_guide;
use crate::refinalize::RefinalizeCoordinator;
use crate::state::{
    ActorType, MAX_TITLE_LEN, MeetingState, MeetingStateStore, ReportStatus, StoredSegment,
    public_meeting_summary,
};
use crate::web::auth::{
    AuthRole, TokenPair, parse_query_last, parse_strict_bool, parse_strict_i64,
};
use crate::web::ws::WsHub;

/// Embedded self-contained Meeting Dashboard SPA served on `GET /m/{token}` when no external
/// `dist_dir/index.html` override is configured.
pub const EMBEDDED_DASHBOARD_HTML: &str = include_str!("../../webui/index.html");

/// Factory creating a fresh [`MeetingAgentCore`] for post-meeting re-insights passes.
pub type RerunCoreFactory =
    Arc<dyn Fn(&ConsentDestination) -> Option<Arc<dyn MeetingAgentCore>> + Send + Sync>;

#[derive(Clone, Copy)]
pub enum DashboardControl {
    Pause,
    Resume,
    End,
}

/// A desktop host also owns the audio monitor, worker leases and UI events.
#[async_trait::async_trait]
pub trait DashboardControls: Send + Sync {
    /// Resolve the current opt-in and local route on each request. A disabled
    /// setting must never fall back to the listener's startup snapshot.
    fn local_judge(&self, review: bool) -> Option<Arc<dyn FastJudge>>;
    fn read_sources(&self, id: &str) -> Option<Arc<dyn ReadSourceProvider>>;
    async fn control(&self, meeting_id: &str, control: DashboardControl) -> Result<(), String>;
    fn delete_saved(&self, meeting_id: &str) -> Result<bool, String>;
    fn insights_changed(&self, meeting_id: &str, enabled: bool);
    fn insights_destination(&self) -> Option<ConsentDestination>;
    fn saved_destination(&self, meeting: &ow_db::meetings::Meeting) -> Option<ConsentDestination>;
    fn report_runner(&self, id: &str, dest: &ConsentDestination)
    -> Option<Arc<CustomReportRunner>>;
}

/// Shared state wired into the `axum` dashboard router.
pub struct DashboardState {
    pub engine: Arc<MeetingEngine>,
    pub controls: Option<Arc<dyn DashboardControls>>,
    pub repo: Arc<MeetingsRepository>,
    pub hub: Arc<WsHub>,
    pub refinalize: Arc<RefinalizeCoordinator>,
    pub consent_gate: Arc<dyn MeetingConsentGate>,
    pub spool_root: PathBuf,
    pub dist_dir: Option<PathBuf>,
    pub base_url: std::sync::Mutex<String>,
    pub settings: AppSettings,
    /// Optional default destination used when the host dashboard asks to enable AI insights,
    /// generate a custom report, or re-run saved insights (always asks `consent_gate` freshly!).
    pub insights_destination: Option<ConsentDestination>,
    /// Optional local FastJudge (cloud judges are rejected automatically).
    pub fast_judge: Option<Arc<dyn FastJudge>>,
    /// Optional custom report runner.
    pub report_runner: Option<Arc<CustomReportRunner>>,
    /// Optional factory for fresh re-insights agent cores.
    pub rerun_core_factory: Option<RerunCoreFactory>,
    /// Optional read source provider for re-insights passes.
    pub read_sources: Option<Arc<dyn ReadSourceProvider>>,
    /// Optional static archive tokens when serving archived meetings without a live session.
    pub fallback_tokens: Option<TokenPair>,
}

impl DashboardState {
    fn resolve(&self, token: &str) -> Option<(AuthRole, Option<DashboardSession>)> {
        if let Some(live) = self.engine.dashboard_session() {
            let role = TokenPair::authenticate_pair(&live.host, &live.guest, token)?;
            return Some((role, Some(live)));
        }
        let archive = self.fallback_tokens.as_ref()?;
        let role = archive
            .authenticate(token)
            .or_else(|| TokenPair::authenticate_pair(&self.engine.archive_host()?, "", token))?;
        Some((role, None))
    }

    fn authenticate(
        &self,
        raw_query: Option<&str>,
    ) -> Result<(AuthRole, Option<DashboardSession>), Response> {
        let presented = parse_query_last(raw_query, "token").unwrap_or_default();
        self.resolve(&presented)
            .ok_or_else(|| json_err(StatusCode::UNAUTHORIZED, "invalid token"))
    }

    fn live_host(&self, raw_query: Option<&str>) -> Result<DashboardSession, Response> {
        match self.authenticate(raw_query)? {
            (AuthRole::Host, Some(live)) => Ok(live),
            (AuthRole::Host, None) => Err(json_err(StatusCode::CONFLICT, "No active meeting.")),
            _ => Err(json_err(StatusCode::FORBIDDEN, "host token required")),
        }
    }

    fn require_host(&self, raw_query: Option<&str>) -> Result<(), Response> {
        match self.authenticate(raw_query)?.0 {
            AuthRole::Host => Ok(()),
            AuthRole::Guest => Err(json_err(StatusCode::FORBIDDEN, "host token required")),
        }
    }

    fn base_url(&self) -> String {
        self.base_url.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn transcript_store(
        &self,
        id: &str,
        query: Option<&str>,
    ) -> Result<Option<Arc<MeetingStateStore>>, Response> {
        let (role, session) = self.authenticate(query)?;
        if let Some(live) = session.filter(|s| s.id == id) {
            return Ok(Some(live.store));
        }
        if role == AuthRole::Guest {
            return Err(json_err(
                StatusCode::FORBIDDEN,
                "guest access is current meeting only",
            ));
        }
        if !self.repo.meeting_exists(id).unwrap_or(false) {
            return Err(json_err(StatusCode::NOT_FOUND, "unknown meeting"));
        }
        Ok(None)
    }

    fn meeting_state(&self, id: &str) -> Result<MeetingState, Response> {
        if let Some(live) = self.engine.dashboard_session().filter(|s| s.id == id) {
            return Ok(live.store.snapshot());
        }
        MeetingStateStore::saved_state(&self.repo, id)
            .map(|(state, _)| state)
            .map_err(|_| json_err(StatusCode::NOT_FOUND, "unknown meeting"))
    }

    fn report_store(&self, id: &str) -> Result<Arc<MeetingStateStore>, Response> {
        if let Some(live) = self.engine.dashboard_session().filter(|s| s.id == id) {
            return Ok(live.store);
        }
        MeetingStateStore::open_from_db(self.repo.clone(), id)
            .map(Arc::new)
            .map_err(|_| json_err(StatusCode::NOT_FOUND, "meeting not found"))
    }

    fn load_meeting_state_and_segments(
        &self,
        meeting_id: &str,
    ) -> Result<(MeetingState, Vec<StoredSegment>, bool), Response> {
        if let Some(live) = self
            .engine
            .dashboard_session()
            .filter(|s| s.id == meeting_id)
        {
            let store = live.store;
            return Ok((store.snapshot(), store.segments(), true));
        }
        let store = MeetingStateStore::open_from_db(Arc::clone(&self.repo), meeting_id)
            .map_err(|_| json_err(StatusCode::NOT_FOUND, "meeting not found"))?;
        Ok((store.snapshot(), store.segments(), false))
    }
}

/// Build the full `axum` Meeting Dashboard router matching `meeting_api.py` & `meeting_ws.py`.
pub fn build_router(state: Arc<DashboardState>) -> Router {
    Router::new()
        // Page & static bundle
        .route("/m/{token}", get(get_dashboard_page))
        .route("/assets/{*path}", get(get_asset))
        // WebSocket
        .route("/ws", get(ws_upgrade))
        // Live session & transcript
        .route("/api/session", get(get_session))
        .route("/api/transcript", get(get_live_transcript))
        // History & per-meeting routes
        .route("/api/meetings", get(list_meetings))
        .route("/api/meetings/{id}", get(get_meeting_detail))
        .route("/api/meetings/{id}", delete(delete_meeting))
        .route("/api/meetings/{id}/state", get(get_meeting_state))
        .route("/api/meetings/{id}/transcript", get(get_meeting_transcript))
        .route(
            "/api/meetings/{id}/segments/{seg_id}",
            get(get_meeting_segment),
        )
        .route("/api/meetings/{id}/audio", get(get_meeting_audio))
        .route("/api/meetings/{id}/rename", post(post_rename_meeting))
        .route("/api/meetings/{id}/reinsights", post(post_reinsights))
        .route("/api/meetings/{id}/respeakers", post(post_respeakers))
        .route("/api/meetings/{id}/review", post(post_review))
        .route("/api/meetings/{id}/reports", post(post_create_report))
        .route("/api/meetings/{id}/reports/{rid}", delete(delete_report))
        .route(
            "/api/meetings/{id}/reports/{rid}/download",
            get(download_report),
        )
        // Search, audit, exports
        .route("/api/search", get(get_search))
        .route("/api/events", get(get_events))
        .route("/api/export/{format}", get(get_export))
        // Meeting controls
        .route("/api/meeting/notes/request", post(post_note_request))
        .route("/api/meeting/end", post(post_end_meeting))
        .route(
            "/api/meeting/finalization/skip",
            post(post_skip_finalization),
        )
        .route("/api/meeting/pause", post(post_pause_meeting))
        .route("/api/meeting/resume", post(post_resume_meeting))
        .route("/api/meeting/cloud", post(post_cloud_toggle))
        .route(
            "/api/meeting/tokens/regenerate",
            post(post_regenerate_tokens),
        )
        .fallback(not_found_handler)
        .with_state(state)
}

fn json_err(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": detail.into() }))).into_response()
}

async fn not_found_handler() -> Response {
    json_err(StatusCode::NOT_FOUND, "Not Found")
}

// ============================================================================
// Page, static assets, WebSocket
// ============================================================================

async fn get_dashboard_page(
    State(st): State<Arc<DashboardState>>,
    AxumPath(token): AxumPath<String>,
) -> Response {
    if st.resolve(&token).is_none() {
        return json_err(StatusCode::NOT_FOUND, "Invalid meeting link");
    }
    if let Some(dist) = &st.dist_dir {
        let index_path = dist.join("index.html");
        if let Ok(html) = std::fs::read_to_string(&index_path) {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                html,
            )
                .into_response();
        }
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        EMBEDDED_DASHBOARD_HTML,
    )
        .into_response()
}

async fn get_asset(
    State(st): State<Arc<DashboardState>>,
    AxumPath(rel_path): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    // These assets contain no meeting data. Serve them with the embedded page
    // even when a configured external bundle is temporarily unavailable.
    let bundled = match rel_path.as_str() {
        "ow-report.js" => Some(include_str!("../../webui/report.js")),
        "ow-archive.js" => Some(include_str!("../../webui/archive.js")),
        "ow-report.css" => Some(include_str!("../../webui/report.css")),
        _ => None,
    };
    if let Some(content) = bundled {
        return (
            [
                (header::CONTENT_TYPE, content_type_for(Path::new(&rel_path))),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            content,
        )
            .into_response();
    }
    let Some(dist) = &st.dist_dir else {
        return json_err(StatusCode::NOT_FOUND, "Not Found");
    };
    let rel = Path::new(&rel_path);
    for comp in rel.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return json_err(StatusCode::NOT_FOUND, "Not Found");
        }
    }
    let full = dist.join("assets").join(rel);
    if !full.is_file() {
        return json_err(StatusCode::NOT_FOUND, "Not Found");
    }
    let Ok(bytes) = std::fs::read(&full) else {
        return json_err(StatusCode::NOT_FOUND, "Not Found");
    };
    let etag = format!(
        "\"{}\"",
        ow_core::identity::sha256_hex(&bytes)[..16].to_owned()
    );
    if let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        && inm == etag
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let mime = content_type_for(&full);
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    if let Ok(ev) = HeaderValue::from_str(&etag) {
        resp.headers_mut().insert(header::ETAG, ev);
    }
    resp
}

async fn ws_upgrade(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let hub = Arc::clone(&st.hub);
    ws.on_upgrade(move |socket| hub.handle_socket(socket, query))
}

// ============================================================================
// Session & Live Transcript
// ============================================================================

async fn get_session(State(st): State<Arc<DashboardState>>, RawQuery(query): RawQuery) -> Response {
    let (role, live) = match st.authenticate(query.as_deref()) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };
    let state = live.as_ref().map(|s| s.store.snapshot());
    let base = st.base_url();
    let (host_url, guest_url) = match (role, &live) {
        (AuthRole::Host, Some(s)) if !base.is_empty() => (
            Some(format!("{}/m/{}", base.trim_end_matches('/'), s.host)),
            Some(format!("{}/m/{}", base.trim_end_matches('/'), s.guest)),
        ),
        _ => (None, None),
    };
    let guide = live
        .as_ref()
        .map_or_else(|| voice_command_guide(&[]), |s| s.voice_guide());
    Json(json!({
        "role": role.as_str(),
        "active": live.is_some(),
        "meeting_id": live.as_ref().map(|s| &s.id),
        "meeting": state.as_ref().map(super::ws::public_live_meeting),
        "state": state.as_ref().map(|s| super::ws::visible_state(s, role)).unwrap_or_else(|| json!({})),
        "host_url": host_url,
        "guest_url": guest_url,
        "voice_commands": guide,
        "voice_command_guide": guide,
        "guests": live.as_ref().map(|s| st.hub.guests_for(&s.id)).unwrap_or_default(),
    })).into_response()
}

async fn get_live_transcript(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    let store = match st.authenticate(query.as_deref()) {
        Ok((_, Some(s))) => s.store,
        Ok((_, None)) => {
            return Json(json!({ "items": [], "next_cursor": Value::Null })).into_response();
        }
        Err(resp) => return resp,
    };
    paginate_segments(&st, "", Some(&store), query.as_deref())
}

// ============================================================================
// History & Per-Meeting Routes
// ============================================================================

async fn list_meetings(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }

    let limit = match parse_query_last(query.as_deref(), "limit") {
        None => 50usize,
        Some(raw) => match parse_strict_i64(&raw) {
            Ok(v) => v.clamp(1, 100) as usize,
            _ => return json_err(StatusCode::BAD_REQUEST, "invalid limit"),
        },
    };
    let before = match parse_query_last(query.as_deref(), "cursor").filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => match decode_cursor::<(DateTime<Utc>, String)>(&raw) {
            Some(cursor) => Some(cursor),
            None => return json_err(StatusCode::BAD_REQUEST, "invalid meeting cursor"),
        },
    };
    let mut filters = Vec::new();
    for key in ["has_decisions", "has_actions", "needs_attention"] {
        if let Some(raw) = parse_query_last(query.as_deref(), key) {
            match parse_strict_bool(&raw) {
                Ok(true) => filters.push(key),
                Ok(false) => {}
                Err(msg) => return json_err(StatusCode::BAD_REQUEST, msg),
            }
        }
    }
    let since = parse_query_last(query.as_deref(), "since").unwrap_or_default();
    let q = parse_query_last(query.as_deref(), "q").unwrap_or_default();
    let page = tokio::task::spawn_blocking(move || {
        let mut rows = st.repo.history_page(&q, &since, before, limit + 1)?;
        let next = if rows.len() > limit {
            rows.truncate(limit);
            let last = &rows[limit - 1];
            Some(URL_SAFE_NO_PAD.encode(json!([last.started_at.to_rfc3339(), last.id]).to_string()))
        } else {
            None
        };
        // Apply digest filters after paging. Even an empty window can have a continuation.
        let meetings: Vec<_> = rows
            .iter()
            .map(public_meeting_summary)
            .filter(|row| filters.iter().all(|key| row[*key] == true))
            .collect();
        Ok::<_, ow_db::DbError>(json!({"meetings":meetings,"next_cursor":next}))
    })
    .await;
    match page {
        Ok(Ok(data)) => Json(data).into_response(),
        _ => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not load meeting history.",
        ),
    }
}

async fn get_meeting_detail(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let include_transcript = match parse_query_last(query.as_deref(), "include_transcript") {
        None => true,
        Some(raw) => match parse_strict_bool(&raw) {
            Ok(b) => b,
            Err(msg) => return json_err(StatusCode::BAD_REQUEST, msg),
        },
    };
    let Some(row) = st.repo.get(&id).ok().flatten() else {
        return json_err(StatusCode::NOT_FOUND, "unknown meeting");
    };
    let live = st.engine.dashboard_session().filter(|s| s.id == id);
    let state = match st.meeting_state(&id) {
        Ok(state) => state,
        Err(resp) => return resp,
    };
    let (segments, next) = if include_transcript {
        match segment_page(&st, &id, live.as_ref().map(|s| s.store.as_ref()), None, 500) {
            Ok(page) => page,
            Err(resp) => return resp,
        }
    } else {
        (Vec::new(), None)
    };
    let repo = st.repo.clone();
    let meta = tokio::task::spawn_blocking(move || {
        let mut summary = public_meeting_summary(&row);
        let audio = crate::playback::local_audio(&repo, &row);
        let chunks = match audio {
            Some(ow_core::meeting_audio::MeetingAudio::Chunks { parts, .. }) => parts.len(),
            Some(_) => 1,
            None => 0,
        };
        let system = row
            .spool_dir
            .as_deref()
            .map(Path::new)
            .and_then(crate::playback::system_audio_track)
            .is_some();
        let lines = repo.transcript_count(&row.id)?;
        summary["has_transcript"] = json!(lines > 0);
        summary["has_audio"] = json!(chunks > 0);
        summary["can_rerun_speakers"] = json!(system);
        summary["content_summary"] = json!({
            "has_audio":chunks>0,"has_loopback_audio":system,"has_transcript":lines>0,
            "is_empty":chunks==0 && lines==0,"audio_chunks":chunks,"transcript_segments":lines,
            "can_rerun_speakers":system,
        });
        Ok::<_, ow_db::DbError>(summary)
    })
    .await;
    let Ok(Ok(meeting)) = meta else {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not load recording information.",
        );
    };
    Json(json!({
        "meeting": meeting,
        "meeting_id": state.meeting_id,
        "title": state.title,
        "status": state.status,
        "live": live.is_some(),
        "state": state,
        "segments": segments,
        "transcript_next_cursor": next,
        "transcript_included": include_transcript,
    }))
    .into_response()
}

async fn get_meeting_state(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    match st.meeting_state(&id) {
        Ok(state) => Json(json!({"state": state})).into_response(),
        Err(resp) => resp,
    }
}

async fn get_meeting_transcript(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    match st.transcript_store(&id, query.as_deref()) {
        Ok(store) => paginate_segments(&st, &id, store.as_deref(), query.as_deref()),
        Err(resp) => resp,
    }
}

async fn get_meeting_segment(
    State(st): State<Arc<DashboardState>>,
    AxumPath((id, seg_id)): AxumPath<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let segment = match st.transcript_store(&id, query.as_deref()) {
        Ok(Some(store)) => store.get_segment(&seg_id),
        Ok(None) => st
            .repo
            .saved_segment(&id, &seg_id)
            .ok()
            .flatten()
            .map(|(segment, speaker)| StoredSegment::from_saved(segment, speaker)),
        Err(resp) => return resp,
    };
    match segment {
        Some(seg) => Json(seg).into_response(),
        None => json_err(StatusCode::NOT_FOUND, "unknown segment"),
    }
}

async fn get_meeting_audio(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    use tokio_util::io::ReaderStream;

    let repo = Arc::clone(&st.repo);
    let path = tokio::task::spawn_blocking(move || {
        let meeting = repo.get(&id).ok()??;
        let audio = crate::playback::local_audio(&repo, &meeting)?;
        crate::playback::local_playback(audio).ok()
    })
    .await;
    let Ok(Some(path)) = path else {
        return json_err(StatusCode::NOT_FOUND, "meeting audio is unavailable");
    };
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
        return json_err(StatusCode::NOT_FOUND, "meeting audio is unavailable");
    };
    let Ok(metadata) = file.metadata().await else {
        return json_err(StatusCode::NOT_FOUND, "meeting audio is unavailable");
    };
    let Ok(total) = usize::try_from(metadata.len()) else {
        return json_err(StatusCode::PAYLOAD_TOO_LARGE, "meeting audio is too large");
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, len) = if let Some(range) = range {
        let Some((start, end)) = parse_byte_range(range, total) else {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return resp;
        };
        if file
            .seek(std::io::SeekFrom::Start(start as u64))
            .await
            .is_err()
        {
            return json_err(StatusCode::NOT_FOUND, "meeting audio is unavailable");
        }
        (start, end - start + 1)
    } else {
        (0, total)
    };
    let body = Body::from_stream(ReaderStream::new(file.take(len as u64)));
    let mut resp = Response::new(body);
    if range.is_some() {
        *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{}/{total}", start + len - 1))
        {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len as u64));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    resp
}

// ============================================================================
// Search, Audit, Export
// ============================================================================

async fn get_search(State(st): State<Arc<DashboardState>>, RawQuery(query): RawQuery) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let q = parse_query_last(query.as_deref(), "q").unwrap_or_default();
    let mode = parse_query_last(query.as_deref(), "mode")
        .unwrap_or_else(|| "keyword".to_owned())
        .trim()
        .to_ascii_lowercase();
    if !matches!(mode.as_str(), "keyword" | "semantic") {
        return json_err(StatusCode::BAD_REQUEST, "invalid search mode");
    }

    let recall = MeetingRecallService::new(Arc::clone(&st.repo));
    if mode == "semantic" {
        let judge = match &st.controls {
            Some(controls) => controls.local_judge(false),
            None => st.fast_judge.clone(),
        };
        match recall.semantic_search(&q, judge, 50).await {
            Ok(res) => Json(res).into_response(),
            Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        }
    } else {
        match recall.keyword_search(&q, 50) {
            Ok(hits) => Json(json!({
                "mode": "keyword",
                "used_semantic": false,
                "message": Value::Null,
                "hits": hits,
            }))
            .into_response(),
            Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        }
    }
}

async fn get_events(State(st): State<Arc<DashboardState>>, RawQuery(query): RawQuery) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let before_seq = match parse_query_last(query.as_deref(), "before_seq") {
        None => None,
        Some(raw) => match parse_strict_i64(&raw) {
            Ok(v) if v >= 0 => Some(v as u64),
            _ => return json_err(StatusCode::BAD_REQUEST, "invalid before_seq"),
        },
    };
    let limit = match parse_query_last(query.as_deref(), "limit") {
        None => 50usize,
        Some(raw) => match parse_strict_i64(&raw) {
            Ok(v) if v >= 1 => (v as usize).min(500),
            _ => return json_err(StatusCode::BAD_REQUEST, "invalid limit"),
        },
    };
    let events = st
        .engine
        .active_store()
        .map(|s| s.audit_events(before_seq, limit))
        .unwrap_or_default();
    Json(json!({ "events": events })).into_response()
}

async fn get_export(
    State(st): State<Arc<DashboardState>>,
    AxumPath(fmt_raw): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let Some(format) = ExportFormat::parse(&fmt_raw) else {
        return json_err(StatusCode::BAD_REQUEST, "unsupported export format");
    };
    let meeting_id = match parse_query_last(query.as_deref(), "meeting_id")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| st.engine.active_meeting_id())
    {
        Some(id) => id,
        None => return json_err(StatusCode::NOT_FOUND, "meeting not found"),
    };
    let store = match st.report_store(&meeting_id) {
        Ok(x) => x,
        Err(resp) => return resp,
    };
    let state = store.snapshot();
    let result = if format == ExportFormat::Json {
        match st.repo.get(&meeting_id) {
            Ok(Some(row)) => crate::export::export_json_from_store(&store, &state, &row),
            Ok(None) => return json_err(StatusCode::NOT_FOUND, "meeting not found"),
            Err(_) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, "could not load meeting"),
        }
    } else {
        export_meeting(format, &state, &store.segments())
    };
    match result {
        Ok(body) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, format.content_type().to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"meeting.{}\"", format.extension()),
                ),
            ],
            body,
        )
            .into_response(),
        Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

// ============================================================================
// Reports, Review, Rename, Re-runs, Delete
// ============================================================================

async fn download_report(
    State(st): State<Arc<DashboardState>>,
    AxumPath((id, rid)): AxumPath<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let (state, _, _) = match st.load_meeting_state_and_segments(&id) {
        Ok(x) => x,
        Err(resp) => return resp,
    };
    let Some(rep) = state.custom_reports.iter().find(|r| r.id == rid) else {
        return json_err(StatusCode::NOT_FOUND, "report not found");
    };
    if rep.status != crate::state::ReportStatus::Ready {
        return json_err(StatusCode::CONFLICT, "report is not ready");
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        rep.markdown.clone(),
    )
        .into_response()
}

async fn delete_report(
    State(st): State<Arc<DashboardState>>,
    AxumPath((id, rid)): AxumPath<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let Ok(_claim) = st.refinalize.claim(&id) else {
        return json_err(
            StatusCode::CONFLICT,
            "Wait for the current meeting update to finish.",
        );
    };
    let store = match st.report_store(&id) {
        Ok(store) => store,
        Err(resp) => return resp,
    };
    let res = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "remove_custom_report", "id": rid })],
    );
    if res.first().is_some_and(|r| r.ok) {
        Json(json!({ "ok": true, "removed_id": rid })).into_response()
    } else {
        json_err(StatusCode::NOT_FOUND, "report not found")
    }
}

async fn post_create_report(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let parsed: Value = match serde_json::from_str::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid json body"),
    };
    let Some(req_text) = parsed.get("request").and_then(Value::as_str) else {
        return json_err(StatusCode::BAD_REQUEST, "request must be a string");
    };
    let trimmed = req_text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_REPORT_REQUEST_CHARS {
        return json_err(
            StatusCode::BAD_REQUEST,
            "request must be between 1 and 2000 characters",
        );
    }

    let meeting_title = match st.meeting_state(&id) {
        Ok(state) => state.title,
        Err(resp) => return resp,
    };

    // Enforce `a30-dashboard-fresh-approval`: browser-initiated custom report requires
    // fresh desktop approval naming this meeting and destination.
    let dest = match &st.controls {
        Some(controls) => st
            .repo
            .get(&id)
            .ok()
            .flatten()
            .and_then(|meeting| controls.saved_destination(&meeting)),
        None => st.insights_destination.clone(),
    };
    let Some(dest) = dest else {
        return json_err(StatusCode::CONFLICT, "No report writer configured.");
    };
    if dest.requires_external_approval() {
        let req = InsightsConsentRequest {
            meeting_id: id.clone(),
            meeting_title,
            purpose: ConsentPurpose::CustomReport,
            destination: dest.clone(),
            from_dashboard: true,
        };
        if let ConsentDecision::Declined { reason } =
            st.consent_gate.request_insights_consent(&req).await
        {
            return json_err(StatusCode::FORBIDDEN, reason);
        }
    }

    let runner = match &st.controls {
        Some(controls) => controls.report_runner(&id, &dest),
        None => st.report_runner.clone(),
    };
    let Some(runner) = runner else {
        return json_err(
            StatusCode::CONFLICT,
            "Custom reports are not configured for this session.",
        );
    };

    let Ok(_claim) = st.refinalize.claim(&id) else {
        return json_err(
            StatusCode::CONFLICT,
            "Wait for the current meeting update to finish.",
        );
    };
    let store = match st.report_store(&id) {
        Ok(store) => store,
        Err(resp) => return resp,
    };
    match runner.generate(&store, trimmed).await {
        Ok(out) => Json(out).into_response(),
        Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_review(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let parsed: Value = match serde_json::from_str::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid review action"),
    };
    let Some(op) = parsed.get("op").and_then(Value::as_str) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid review action");
    };
    if !matches!(
        op,
        "start" | "accept" | "skip" | "note" | "review_answer" | "review_skip" | "review_reopen"
    ) {
        return json_err(StatusCode::BAD_REQUEST, "invalid review action");
    }

    let Ok(_claim) = st.refinalize.claim(&id) else {
        return json_err(StatusCode::CONFLICT, "Wait for final insights to finish.");
    };
    let store = if st.engine.active_meeting_id().as_deref() == Some(id.as_str()) {
        match st.engine.active_store() {
            Some(s) => s,
            None => return json_err(StatusCode::NOT_FOUND, "meeting not found"),
        }
    } else {
        match MeetingStateStore::open_from_db(Arc::clone(&st.repo), &id) {
            Ok(s) => Arc::new(s),
            Err(_) => return json_err(StatusCode::NOT_FOUND, "meeting not found"),
        }
    };

    let state = store.snapshot();
    if state.status != "ended"
        || matches!(state.finalization.status.as_str(), "pending" | "running")
    {
        return json_err(StatusCode::CONFLICT, "Wait for final insights to finish.");
    }
    if state
        .custom_reports
        .iter()
        .any(|r| r.status == ReportStatus::Running)
    {
        return json_err(
            StatusCode::CONFLICT,
            "Wait for the report being written to finish.",
        );
    }
    if op == "start" {
        // Enforce `a30-dashboard-local-judgments`: review runs ONLY on a device-local judge.
        let judge = match &st.controls {
            Some(controls) => controls.local_judge(true),
            None => st.fast_judge.clone(),
        };
        if require_local_judge(judge.clone(), LocalJudgePurpose::InsightReview).is_err() {
            return json_err(
                StatusCode::CONFLICT,
                "Enable insight review and choose a local Fast Judgments model in Settings.",
            );
        }
        let Some(sensitivity) = state
            .runtime
            .get("insight_review_sensitivity")
            .and_then(|v| serde_json::from_value::<InsightReviewSensitivity>(v.clone()).ok())
        else {
            return json_err(
                StatusCode::CONFLICT,
                "Insight review was not enabled for this meeting.",
            );
        };
        if !state.cloud_enabled || (st.controls.is_none() && !st.settings.meetings.review_enabled())
        {
            return json_err(
                StatusCode::CONFLICT,
                "Enable AI insights and insight review for this meeting first.",
            );
        }
        let reviewer = InsightReviewer::new(judge, sensitivity, 12.0);
        let outcome = reviewer.run(&store).await;
        return Json(outcome).into_response();
    }

    if op.starts_with("review_") {
        let results = store.apply(ActorType::Host, Some("host"), &[parsed]);
        let Some(result) = results.first() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "No review result.");
        };
        if !result.ok {
            return json_err(
                StatusCode::CONFLICT,
                result.reason.as_deref().unwrap_or("Cannot apply review."),
            );
        }
        return Json(json!({"ok":true,"state":store.snapshot()})).into_response();
    }
    let item_id = parsed
        .get("review_item_id")
        .or_else(|| parsed.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let new_status = match op {
        "accept" => "accepted",
        "skip" => "skipped",
        _ => "resolved",
    };
    if !state.review.items.iter().any(|q| q.id == item_id) {
        return json_err(StatusCode::BAD_REQUEST, "unknown_review_question");
    }
    let note = parsed.get("note").and_then(Value::as_str);
    let applied = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({
            "op": "update_review",
            "review_item_id": item_id,
            "item_status": new_status,
            "note": note,
        })],
    );
    if !applied.first().is_some_and(|r| r.ok) {
        return json_err(StatusCode::CONFLICT, "Could not save the review.");
    }
    Json(json!({ "ok": true, "review": store.snapshot().review })).into_response()
}

async fn post_note_request(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    let live = match st.authenticate(query.as_deref()) {
        Ok((_, Some(live))) => live,
        Ok((_, None)) => {
            return json_err(StatusCode::CONFLICT, NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG);
        }
        Err(resp) => return resp,
    };
    let parsed: Value = match serde_json::from_str::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid json body"),
    };
    let Some(text) = parsed.get("text").and_then(Value::as_str) else {
        return json_err(StatusCode::BAD_REQUEST, "text must be a string");
    };
    if text.trim().is_empty() || text.chars().count() > 4_000 {
        return json_err(
            StatusCode::BAD_REQUEST,
            "text must be between 1 and 4000 characters",
        );
    }
    let request = match st.engine.queue_note_adjustment(&live.id, text) {
        Ok(request) => request,
        Err(err) => return json_err(StatusCode::CONFLICT, err.to_string()),
    };
    match request.finish().await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(err) => json_err(StatusCode::CONFLICT, err.to_string()),
    }
}

async fn post_rename_meeting(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    let parsed: Value = match serde_json::from_str::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid json body"),
    };
    let Some(raw_title) = parsed.get("title").and_then(Value::as_str) else {
        return json_err(StatusCode::BAD_REQUEST, "title must be a string");
    };
    let title = raw_title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE_LEN {
        return json_err(
            StatusCode::BAD_REQUEST,
            "title must be between 1 and 200 characters",
        );
    }

    if st.engine.active_meeting_id().as_deref() == Some(id.as_str())
        && let Some(store) = st.engine.active_store()
    {
        let _ = store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({ "op": "set_title", "text": title })],
        );
        return Json(json!({ "ok": true, "id": id, "title": title })).into_response();
    }

    match st.repo.rename(&id, title) {
        Ok(updated) => {
            Json(json!({ "ok": true, "id": updated.id, "title": updated.title })).into_response()
        }
        Err(_) => json_err(StatusCode::NOT_FOUND, "meeting not found"),
    }
}

async fn post_reinsights(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    if st.engine.active_meeting_id().as_deref() == Some(id.as_str()) && st.engine.is_active() {
        return json_err(StatusCode::CONFLICT, "meeting is still active");
    }
    let Some(meeting) = st.repo.get(&id).ok().flatten() else {
        return json_err(StatusCode::NOT_FOUND, "meeting not found");
    };
    let dest = match &st.controls {
        Some(controls) => controls.saved_destination(&meeting),
        None => st.insights_destination.clone(),
    };
    let Some(dest) = dest.as_ref() else {
        return json_err(
            StatusCode::CONFLICT,
            "No AI insights destination configured.",
        );
    };
    let Some(factory) = &st.rerun_core_factory else {
        return json_err(StatusCode::CONFLICT, "No meeting agent factory configured.");
    };
    let Some(core) = factory(dest) else {
        return json_err(StatusCode::CONFLICT, "Could not create agent core.");
    };
    let sources = match &st.controls {
        Some(controls) => controls.read_sources(&id),
        None => st.read_sources.clone(),
    }
    .unwrap_or_else(|| Arc::new(DisabledReadSources));

    match st
        .refinalize
        .rerun_insights(
            Arc::clone(&st.repo),
            &id,
            dest,
            st.consent_gate.as_ref(),
            true,
            core,
            sources,
            false,
        )
        .await
    {
        Ok(outcome) => Json(outcome).into_response(),
        Err(crate::error::MeetingError::Busy(msg)) => json_err(StatusCode::CONFLICT, msg),
        Err(crate::error::MeetingError::ConsentDeclined(msg)) => {
            json_err(StatusCode::FORBIDDEN, msg)
        }
        Err(crate::error::MeetingError::Validation(msg)) => json_err(StatusCode::BAD_REQUEST, msg),
        Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_respeakers(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    if st.engine.active_meeting_id().as_deref() == Some(id.as_str()) && st.engine.is_active() {
        return json_err(StatusCode::CONFLICT, "meeting is still active");
    }
    let Some(meeting) = st.repo.get(&id).ok().flatten() else {
        return json_err(StatusCode::NOT_FOUND, "meeting not found");
    };
    let dir = meeting
        .spool_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| st.spool_root.join(&id));
    let has_system_audio = crate::playback::system_audio_track(&dir).is_some();
    if !has_system_audio {
        return json_err(
            StatusCode::BAD_REQUEST,
            "No system audio recording is available for this meeting.",
        );
    }
    // Per `a30-dashboard-speakers-local`, the dashboard NEVER uploads to OpenAI.
    json_err(
        StatusCode::BAD_REQUEST,
        automatic_speaker_pass_refusal(&st.settings),
    )
}

async fn delete_meeting(
    State(st): State<Arc<DashboardState>>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    if st.engine.active_meeting_id().as_deref() == Some(id.as_str()) && st.engine.is_active() {
        return json_err(StatusCode::CONFLICT, "cannot delete active meeting");
    }
    // Desktop storage settings can change after the server starts.
    // Ask the owner to resolve the current location and publish the deletion.
    let result = if let Some(controls) = &st.controls {
        controls.delete_saved(&id)
    } else {
        st.refinalize.bump_generation(&id);
        st.repo.delete(&id).map_err(|e| e.to_string())
    };
    match result {
        Ok(true) => {
            if st.controls.is_none() {
                let _ = remove_spool_dir(&st.spool_root, &id);
            }
            Json(json!({ "ok": true, "deleted_id": id })).into_response()
        }
        Ok(false) => json_err(StatusCode::NOT_FOUND, "meeting not found"),
        Err(err) => json_err(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

// ============================================================================
// Meeting Controls
// ============================================================================

async fn control_meeting(
    st: Arc<DashboardState>,
    query: Option<String>,
    control: DashboardControl,
) -> Response {
    let live = match st.live_host(query.as_deref()) {
        Ok(live) => live,
        Err(resp) => return resp,
    };
    // Browser navigation must not cancel audio shutdown or the final save.
    let result = tokio::spawn(async move {
        if !st
            .engine
            .dashboard_session()
            .is_some_and(|s| s.host == live.host)
        {
            return Err("Meeting link expired.".to_owned());
        }
        if let Some(controls) = &st.controls {
            return controls.control(&live.id, control).await;
        }
        match control {
            DashboardControl::Pause => st.engine.pause(),
            DashboardControl::Resume => st.engine.resume(),
            DashboardControl::End => st.engine.end(&CancellationToken::none()).await.map(|_| ()),
        }
        .map_err(|err| err.to_string())
    })
    .await;
    match result {
        Ok(Ok(())) => Json(json!({"ok":true, "status":match control {
            DashboardControl::Pause => "paused",
            DashboardControl::Resume => "active",
            DashboardControl::End => "ended",
        }}))
        .into_response(),
        Ok(Err(err)) => json_err(StatusCode::CONFLICT, err),
        Err(_) => json_err(StatusCode::INTERNAL_SERVER_ERROR, "Meeting control failed."),
    }
}

async fn post_end_meeting(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    control_meeting(st, query, DashboardControl::End).await
}

async fn post_skip_finalization(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    let live = match st.live_host(query.as_deref()) {
        Ok(live) => live,
        Err(resp) => return resp,
    };
    let skipped = st
        .engine
        .external_notes_for(&live.id)
        .is_some_and(|notes| notes.skip_finalization());
    Json(json!({ "ok": true, "skipped": skipped })).into_response()
}

async fn post_pause_meeting(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    control_meeting(st, query, DashboardControl::Pause).await
}

async fn post_resume_meeting(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    control_meeting(st, query, DashboardControl::Resume).await
}

async fn post_cloud_toggle(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    let live = match st.live_host(query.as_deref()) {
        Ok(live) => live,
        Err(resp) => return resp,
    };
    let parsed: Value = match serde_json::from_str::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid json body"),
    };
    let Some(enabled) = parsed.get("enabled").and_then(Value::as_bool) else {
        return json_err(StatusCode::BAD_REQUEST, "enabled must be a boolean");
    };

    if !enabled {
        return match st.engine.set_cloud_enabled(false) {
            Ok(()) => {
                if let Some(controls) = &st.controls {
                    controls.insights_changed(&live.id, false);
                }
                Json(json!({ "ok": true, "enabled":false, "cloud_enabled": false })).into_response()
            }
            Err(err) => json_err(StatusCode::CONFLICT, err.to_string()),
        };
    }

    // Re-read the destination in case desktop settings changed since the server started.
    let destination = match &st.controls {
        Some(controls) => controls.insights_destination(),
        None => st.insights_destination.clone(),
    };
    let Some(dest) = destination else {
        return json_err(
            StatusCode::FORBIDDEN,
            "Choose a built-in note taker in Meeting Intelligence settings on the host computer.",
        );
    };
    match st.engine.enable_live_intelligence(dest, true).await {
        Ok(watermark) => {
            if let Some(controls) = &st.controls {
                controls.insights_changed(&live.id, true);
            }
            Json(json!({
                "ok": true, "enabled": true, "cloud_enabled": true, "watermark_seq": watermark,
            }))
            .into_response()
        }
        Err(crate::error::MeetingError::ConsentDeclined(msg)) => {
            json_err(StatusCode::FORBIDDEN, msg)
        }
        Err(err) => json_err(StatusCode::CONFLICT, err.to_string()),
    }
}

async fn post_regenerate_tokens(
    State(st): State<Arc<DashboardState>>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(resp) = st.require_host(query.as_deref()) {
        return resp;
    }
    match st.engine.regenerate_tokens() {
        Ok(rotated) => {
            st.hub.invalidate_all_sockets();
            let base = st.base_url();
            let prefix = base.trim_end_matches('/');
            Json(json!({
                "host_url": format!("{prefix}/m/{}", rotated.host_token),
                "guest_url": format!("{prefix}/m/{}", rotated.guest_token),
                "host_token": rotated.host_token,
                "guest_token": rotated.guest_token,
            }))
            .into_response()
        }
        Err(err) => json_err(StatusCode::CONFLICT, err.to_string()),
    }
}

// ============================================================================
// Pagination, Range & MIME helpers
// ============================================================================

fn decode_cursor<T: serde::de::DeserializeOwned>(raw: &str) -> Option<T> {
    if raw.len() > 1024 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn paginate_segments(
    st: &DashboardState,
    id: &str,
    store: Option<&MeetingStateStore>,
    raw_query: Option<&str>,
) -> Response {
    let limit = match parse_query_last(raw_query, "limit") {
        None => 500usize,
        Some(raw) => match parse_strict_i64(&raw) {
            Ok(v) if v >= 1 => (v as usize).min(1000),
            _ => return json_err(StatusCode::BAD_REQUEST, "invalid limit"),
        },
    };
    let after = match parse_query_last(raw_query, "cursor").filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            let cursor = decode_cursor::<(f64, String)>(&raw);
            let Some(value) = cursor else {
                return json_err(StatusCode::BAD_REQUEST, "invalid transcript cursor");
            };
            Some(value)
        }
    };
    match segment_page(st, id, store, after, limit) {
        Ok((items, next_cursor)) => {
            Json(json!({"items":items,"next_cursor":next_cursor})).into_response()
        }
        Err(resp) => resp,
    }
}

fn segment_page(
    st: &DashboardState,
    id: &str,
    store: Option<&MeetingStateStore>,
    after: Option<(f64, String)>,
    limit: usize,
) -> Result<(Vec<StoredSegment>, Option<String>), Response> {
    let mut page = if let Some(store) = store {
        store.transcript_page(after, limit + 1)
    } else {
        let after = after.map(|(time, id)| ((time * 1000.).round() as i64, id));
        st.repo
            .transcript_page(id, after, limit + 1)
            .map_err(|_| {
                json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not read saved transcript.",
                )
            })?
            .into_iter()
            .map(|(s, p)| StoredSegment::from_saved(s, p))
            .collect()
    };
    let next_cursor = if page.len() > limit {
        page.truncate(limit);
        let last = &page[limit - 1];
        Some(URL_SAFE_NO_PAD.encode(json!([last.start_s, last.id]).to_string()))
    } else {
        None
    };
    Ok((page, next_cursor))
}

fn parse_byte_range(header_val: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: usize = b.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<usize>().ok()?.min(total - 1)
    };
    if end < start {
        None
    } else {
        Some((start, end))
    }
}

fn content_type_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::Request;
    use http_body_util::BodyExt;
    use ow_db::Database;
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
    use tower::ServiceExt;

    use crate::asr::{MeetingAsrConfig, MeetingAsrWorker};
    use crate::capture::FakeMeetingAudioPort;
    use crate::consent::ScriptedConsentGate;
    use crate::engine::{MeetingEngineDeps, MeetingStartOptions};

    #[tokio::test]
    async fn embedded_dashboard_served_for_host_and_guest_while_docs_stay_disabled() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db = Database::in_memory().expect("in-memory db");
        let repo = Arc::new(MeetingsRepository::new(db));
        let speech = Arc::new(FakeSpeechBackend::new());
        speech.load_model(ModelLoadConfig::default()).expect("load");
        let asr = Arc::new(MeetingAsrWorker::new(
            Arc::clone(&speech) as Arc<dyn SpeechBackend>,
            MeetingAsrConfig::default(),
        ));
        let consent = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![]));

        let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
            repo: Arc::clone(&repo),
            audio_port: Arc::new(FakeMeetingAudioPort::new()),
            asr_worker: asr,
            diarizer: None,
            consent_gate: Arc::clone(&consent) as Arc<dyn MeetingConsentGate>,
            core_factory: None,
            read_sources: None,
            fast_judge: None,
        }));

        let started = engine
            .start(MeetingStartOptions {
                title: "Embedded SPA Test".to_owned(),
                spool_root: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .await
            .expect("start meeting");

        let hub = Arc::new(WsHub::new(Arc::clone(&engine), "http://127.0.0.1"));
        let state = Arc::new(DashboardState {
            engine: Arc::clone(&engine),
            repo: Arc::clone(&repo),
            hub,
            refinalize: Arc::new(RefinalizeCoordinator::new()),
            consent_gate: consent,
            spool_root: tmp.path().to_path_buf(),
            dist_dir: None,
            base_url: std::sync::Mutex::new("http://127.0.0.1".to_owned()),
            settings: AppSettings::default(),
            insights_destination: None,
            fast_judge: None,
            report_runner: None,
            rerun_core_factory: None,
            read_sources: None,
            controls: None,
            fallback_tokens: None,
        });
        let app = build_router(state);

        for token in [&started.host_token, &started.guest_token] {
            let resp = app
                .clone()
                .oneshot(
                    Request::get(format!("/m/{token}"))
                        .body(Body::empty())
                        .expect("req"),
                )
                .await
                .expect("oneshot");
            assert_eq!(resp.status(), StatusCode::OK);
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(ct.contains("text/html"), "unexpected content-type: {ct}");
            let bytes = resp.into_body().collect().await.expect("body").to_bytes();
            let html = String::from_utf8(bytes.to_vec()).expect("utf8 html");
            assert!(html.contains("openwhisper-meeting-dashboard"));
            assert!(html.contains("/api/session"));
            assert!(html.contains("/ws?"));
            assert!(html.contains("/audio?"));
            assert!(html.contains("Waiting for desktop consent"));
            assert!(html.contains("Join Meeting as Guest"));
            assert!(
                !html.contains("https://cdn."),
                "must not load external CDNs"
            );
        }

        for blocked in ["/m/invalid-token", "/docs", "/openapi.json"] {
            let resp = app
                .clone()
                .oneshot(Request::get(blocked).body(Body::empty()).expect("req"))
                .await
                .expect("oneshot");
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "{blocked} must return 404"
            );
        }
    }
}
