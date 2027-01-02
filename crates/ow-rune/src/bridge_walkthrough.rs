//! BackendBridge extensions and event hooks for Walkthroughs, Snap, and Live Ink.

use crate::app_models::{SnapDestination, SnapSessionState};
use crate::bridge::BackendBridge;
use crate::live_ink::{LiveInk, Taken, cover_key};
use crate::media::{CachedImage, decode_data_url};
use crate::state::{AppState, Page, ToastTone};
use crate::state_walkthrough::{
    ReviewViewMode, SnapDisplayInfo, WalkthroughDraftAction, active_writeup_version,
    copy_confirmation_message, copy_format_key, format_bytes,
};
use ow_app::controller::{AppController, ControllerError};
use ow_app::phase8_dtos::CaptureRegionInput;
use ow_automation::actions::t3_code;
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_core::settings::SnapRedactStyle;
use ow_core::{WalkthroughCopyFormat, WalkthroughSnapMode};
use ow_meeting::screenshots::ScreenshotTarget;
use ow_platform::capture::CaptureRect;
use ow_walkthrough::desktop::{UiWalkthroughDetail, WalkthroughDocumentAction};
use ow_walkthrough::library::{PromptEdit, RetentionPolicy, load_styles};
use ow_walkthrough::live::{Action as LiveDrawingAction, Display};
use ow_walkthrough::snap::{
    Annotation, Point, PointF, Rect, WindowInfo, paint_annotations, window_targets,
};
use ow_walkthrough::snap_session::{Request as SnapRequest, Source as SnapSource, window_crop};
use ow_walkthrough::write_up::WalkthroughWriting;
use rune::TextEdit;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SNAP_COUNTDOWN_GEN: AtomicU64 = AtomicU64::new(1);
static WRITEUP_OP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Follow-up action to run strictly after a dirty review save succeeds.
#[derive(Clone, Debug)]
pub enum AfterWalkthroughSave {
    None,
    Copy {
        format: WalkthroughCopyFormat,
        version: u32,
    },
    RegenerateWriteup {
        style: String,
        custom_prompt: Option<String>,
    },
    SendToAgent {
        version: u32,
        destination: WalkthroughSendDestination,
        display_name: String,
    },
}

/// Generate a unique operation identifier for `generate_walkthrough_writeup_with_operation`.
#[must_use]
pub fn next_writeup_operation_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let seq = WRITEUP_OP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("rune-wu-{ts}-{seq}")
}

/// A thumbnail is never an editable source. Fetch the original PNG off the UI thread.
pub(crate) fn annotate_shot(s: &mut AppState, tx: &mut rune::Tx, id: &str, shot_id: &str) {
    if s.snap_session.is_some() || s.wt_deep.loading_markup {
        return;
    }
    let (id, shot_id) = (id.to_owned(), shot_id.to_owned());
    if let Some(b) = &s.backend {
        s.wt_deep.loading_markup = true;
        let (wid, sid) = (id.clone(), shot_id.clone());
        b.run_blocking(
            move |ctrl| {
                let url = ctrl
                    .walkthrough_preview(&wid, Some(&sid))
                    .and_then(|shot| shot.image_data_url)
                    .or_else(|| {
                        ctrl.get_walkthrough_detail(&wid)?
                            .screenshot_data_url(
                                &ctrl.save_folders().captures,
                                1,
                                &sid,
                                ow_app::adapters::encode_base64,
                            )
                            .ok()
                    })
                    .ok_or_else(|| "The original screenshot is unavailable.".to_owned())?;
                decode_markup_frame(&url)
            },
            move |s, tx, frame| {
                s.wt_deep.loading_markup = false;
                let still_open = [&s.active_walkthrough, &s.selected_walkthrough]
                    .into_iter()
                    .flatten()
                    .any(|d| d.id == id && d.shots.iter().any(|shot| shot.id == shot_id));
                if still_open && s.snap_session.is_none() {
                    begin_markup(s, tx, id, shot_id, frame);
                }
            },
        );
    } else {
        let frame = s
            .media
            .get(&shot_id)
            .cloned()
            .ok_or_else(|| "Screenshot unavailable.".to_owned());
        begin_markup(s, tx, id, shot_id, frame);
    }
}

fn decode_markup_frame(url: &str) -> Result<CachedImage, String> {
    let bytes = decode_data_url(url).ok_or_else(|| "Invalid screenshot data.".to_owned())?;
    let image = ow_walkthrough::RgbaImage::from_png_bytes(&bytes).map_err(|e| e.to_string())?;
    Ok(CachedImage::from_rgba(
        image.width,
        image.height,
        image.pixels,
    ))
}

fn begin_markup(
    s: &mut AppState,
    tx: &mut rune::Tx,
    walkthrough_id: String,
    shot_id: String,
    frame: Result<CachedImage, String>,
) {
    match frame {
        Ok(frame) => {
            let destination = SnapDestination::WalkthroughShot {
                walkthrough_id,
                shot_id: Some(shot_id),
            };
            s.snap_session = Some(SnapSessionState::new(destination, frame, true));
            crate::windows::snap::open(s, tx);
        }
        Err(err) => s.toast(
            format!("Couldn't open screenshot for markup. {err}"),
            ToastTone::Danger,
            tx,
        ),
    }
}

fn capture_rect_to_snap(r: CaptureRect) -> Rect {
    Rect::new(r.x, r.y, r.width as i32, r.height as i32)
}

fn snap_rect_to_region(r: Rect) -> CaptureRegionInput {
    CaptureRegionInput {
        x: r.x,
        y: r.y,
        width: r.width.max(1) as u32,
        height: r.height.max(1) as u32,
    }
}

fn collect_displays(ctrl: &AppController) -> Vec<SnapDisplayInfo> {
    let mut monitors = ctrl.screen_capture.list_monitors().unwrap_or_default();
    monitors.retain(|m| !m.bounds.is_empty());
    monitors.sort_by_key(|m| if m.is_primary { 0 } else { 1 });
    monitors
        .into_iter()
        .enumerate()
        .map(|(index, m)| SnapDisplayInfo {
            index,
            name: m.name,
            bounds: capture_rect_to_snap(m.bounds),
            scale: if cfg!(target_os = "macos") {
                1.0
            } else {
                m.scale_factor.clamp(0.5, 8.0)
            },
            is_primary: m.is_primary,
        })
        .collect()
}

/// Title of every OpenWhisper window that exists to take the screenshot. These stay out of
/// captures even when OpenWhisper is the subject.
const CAPTURE_TOOL_TITLES: [&str; 5] = [
    "RustyWhisper Walkthrough",
    "RustyWhisper Snap",
    "RustyWhisper Live Ink",
    "RustyWhisper Live Ink Controls",
    "RustyWhisper Live Ink Region",
];

/// Small always-on-top cards. They sit in front of the main window, so a Window shot has to look
/// past them, but the region picker may still snap to them.
const FLOATING_CARD_TITLES: [&str; 3] = [
    "RustyWhisper overlay",
    "RustyWhisper Walkthrough Ready",
    "RustyWhisper Call",
];

fn is_openwhisper_title(title: &str) -> bool {
    title == "RustyWhisper" || title.starts_with("RustyWhisper ")
}

/// Whether captures must skip the window with this title.
fn skips_capture(title: &str, capture_own: bool) -> bool {
    if capture_own {
        CAPTURE_TOOL_TITLES.contains(&title)
    } else {
        is_openwhisper_title(title)
    }
}

fn captures_own_windows(ctrl: &AppController) -> bool {
    let general = ctrl.core_settings_snapshot().general;
    general.developer_mode && general.developer_capture_own_windows
}

/// Front window for a Window shot while OpenWhisper is the subject, clipped to the display that
/// shows most of it. The app may sit on any monitor, not only the primary one.
fn front_window_on_any_display(displays: &[Rect], windows: &[WindowInfo]) -> Option<Rect> {
    windows
        .iter()
        .filter(|w| !FLOATING_CARD_TITLES.contains(&w.title.as_str()))
        .find_map(|w| {
            displays
                .iter()
                .filter_map(|&bounds| {
                    window_crop(
                        bounds,
                        Point::new(bounds.x, bounds.y),
                        SnapSource::Panel,
                        std::slice::from_ref(w),
                    )
                })
                .max_by_key(|r| i64::from(r.width) * i64::from(r.height))
        })
}

fn collect_windows(ctrl: &AppController) -> Vec<WindowInfo> {
    let capture_own = captures_own_windows(ctrl);
    ctrl.screen_capture
        .list_windows()
        .unwrap_or_default()
        .into_iter()
        .filter(ow_platform::capture::WindowInfo::is_pickable)
        .map(|win| {
            let skip = skips_capture(&win.title, capture_own);
            WindowInfo {
                id: win.handle as u64,
                title: win.title,
                frame: capture_rect_to_snap(win.bounds),
                visible: true,
                minimized: false,
                cloaked: false,
                is_own_window: skip,
            }
        })
        .collect()
}

fn compute_window_targets(bounds: Rect, windows: &[WindowInfo]) -> Vec<Rect> {
    window_targets(bounds, windows)
        .into_iter()
        .map(|r| {
            let r = r.intersect(bounds);
            Rect::new(r.x - bounds.x, r.y - bounds.y, r.width, r.height)
        })
        .collect()
}

/// The displays to draw on, starting with the one the person is using.
fn drawing_displays(ctrl: &AppController) -> Vec<Display> {
    let mut displays = collect_displays(ctrl);
    if let Some(at) = pointer() {
        displays.sort_by_key(|d| !d.bounds.contains(at));
    }
    displays
        .into_iter()
        .map(|d| Display {
            name: d.name,
            bounds: d.bounds,
            scale: d.scale,
            targets: Vec::new(),
        })
        .collect()
}

pub(crate) fn pointer() -> Option<Point> {
    #[cfg(windows)]
    return ow_platform::windows_ext::pointer_position().map(|(x, y)| Point::new(x, y));
    #[cfg(not(windows))]
    None
}

/// Every recording has the drawing bar, with or without Auto Mode.
fn show_drawing_bar(s: &AppState, id: &str, auto: bool) {
    let shown = s.ink_session.as_ref().is_some_and(|ink| ink.live.id == id);
    if let Some(b) = s.backend.clone().filter(|_| !shown) {
        b.open_live_ink_session(id.to_owned(), auto);
    }
}

// Hotkeys and automation start captures without a button callback. Bind the controls
// to the event ID immediately, before the full storyboard comes back from the worker.
fn begin_recording(s: &mut AppState, id: &str, status: &str, tx: &mut rune::Tx) {
    if !s.is_recording_walkthrough(id) {
        s.active_walkthrough = Some(UiWalkthroughDetail {
            id: id.to_owned(),
            status: status.to_owned(),
            ..Default::default()
        });
        if !s.has_unsaved_walkthrough_edits() {
            s.wt_deep.library_selected_id = Some(id.to_owned());
        }
        s.walkthrough_ui.elapsed_secs = 0.0;
        s.walkthrough_ui.voice_ticks.clear();
        s.walkthrough_ui.cancel_confirming = false;
        s.walkthrough_ui.note_held = false;
        s.wt_deep.finishing = false;
        s.wt_deep.done_delivery_open = false;
        s.wt_deep.expanded_live_shot_id = None;
        s.wt_deep.ready_receipt_label = None;
        s.walkthrough_recording = true;
        if s.backend.is_some() {
            crate::windows::walkthrough_column::open(s, tx);
        }
    }
    s.walkthrough_paused = status == "paused";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordingEnd {
    Finishing,
    Discarded,
    Closed,
}

impl RecordingEnd {
    fn from_update(payload: &Value) -> Self {
        if payload["discarded"] == true {
            Self::Discarded
        } else {
            Self::Closed
        }
    }
}

fn stop_recording(s: &mut AppState, id: &str, end: RecordingEnd) {
    if s.active_walkthrough.as_ref().is_none_or(|d| d.id != id) {
        return;
    }
    s.walkthrough_recording = false;
    s.walkthrough_paused = false;
    s.walkthrough_ui.note_held = false;
    s.walkthrough_ui.cancel_confirming = false;
    s.wt_deep.finishing = end == RecordingEnd::Finishing;
    s.wt_deep.saving_snap_for = None;
    crate::windows::snap::discard_for(s, id);
    if s.wt_deep.snap_countdown_id.as_deref() == Some(id) {
        SNAP_COUNTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
    }
    if !s.wt_deep.finishing {
        s.active_walkthrough = None;
    }
    crate::windows::walkthrough_column::close(s);
    if s.ink_session.as_ref().is_some_and(|ink| ink.live.id == id) {
        crate::windows::ink::end(s);
    }
    s.wt_deep.snap_countdown_secs = 0;
    s.wt_deep.snap_countdown_id = None;
    crate::windows::main_window::walkthrough_stopped(s, id, end == RecordingEnd::Discarded);
}

pub(crate) fn apply_live_detail(s: &mut AppState, detail: UiWalkthroughDetail) {
    if !s.is_recording_walkthrough(&detail.id) {
        return;
    }
    if !s.has_unsaved_walkthrough_edits() {
        s.wt_deep.sync_from_detail(&detail, false);
        s.selected_walkthrough = Some(detail.clone());
    }
    s.active_walkthrough = Some(detail);
}

pub(crate) fn captured(s: &mut AppState, detail: UiWalkthroughDetail, tx: &mut rune::Tx) {
    if !s.is_recording_walkthrough(&detail.id) {
        return;
    }
    if let Some(b) = s.backend.clone() {
        let ids = detail.shots.iter().map(|shot| shot.id.clone()).collect();
        b.load_walkthrough_shot_thumbnails(detail.id.clone(), ids);
    }
    apply_live_detail(s, detail);
    s.walkthrough_toast("Captured walkthrough step", tx);
}

fn apply_taken(s: &mut AppState, taken: Taken, tx: &mut rune::Tx) {
    match taken {
        Ok(Some(detail)) => captured(s, detail, tx),
        Ok(None) => s.toast("Screenshot copied", ToastTone::Success, tx),
        Err(error) => {
            s.wt_deep.ink_error = Some(error.clone());
            s.toast(error, ToastTone::Danger, tx);
        }
    }
}

/// Apply live backend events specific to Walkthroughs, Snap, and Live Ink.
pub fn on_event(s: &mut AppState, event_name: &str, payload: &Value, tx: &mut rune::Tx) {
    match event_name {
        "walkthrough:writing" => {
            if payload.is_null() {
                s.wt_deep.writing_job = None;
                s.wt_deep.local_writeup_op = None;
                s.wt_deep.writing_error = None;
                s.walkthrough_writing = false;
                s.walkthrough_ui.writing_label = None;
            } else if let Ok(job) = serde_json::from_value::<WalkthroughWriting>(payload.clone()) {
                s.walkthrough_writing = true;
                s.walkthrough_ui.writing_label =
                    Some(crate::state_walkthrough::writing_label(&job));
                s.wt_deep.writing_job = Some(job);
            }
            tx.wake_after(Duration::ZERO);
        }
        "walkthrough:ready" => {
            if payload.is_null() {
                s.wt_deep.ready_hydrated_key = None;
                s.wt_deep.ready_send_target = None;
                s.wt_deep.ready_receipt_label = None;
            }
        }
        "walkthrough:removed" => {
            if let Some(ids) = payload.get("ids").and_then(Value::as_array) {
                let removed: Vec<String> = ids
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                for id in &removed {
                    stop_recording(s, id, RecordingEnd::from_update(payload));
                }
                s.walkthroughs.retain(|w| !removed.contains(&w.id));
                if s.selected_walkthrough
                    .as_ref()
                    .is_some_and(|d| removed.contains(&d.id))
                {
                    s.selected_walkthrough = None;
                    s.wt_deep.synced_detail_id = None;
                }
                if s.wt_deep
                    .library_selected_id
                    .as_ref()
                    .is_some_and(|id| removed.contains(id))
                {
                    s.wt_deep.library_selected_id =
                        s.selected_walkthrough.as_ref().map(|d| d.id.clone());
                    if s.wt_deep.library_open
                        && s.selected_walkthrough.is_none()
                        && let Some(first) = s.walkthroughs.first()
                    {
                        let id = first.id.clone();
                        crate::pages::walkthrough::select_walkthrough(s, &id);
                    }
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "walkthrough:updated" => {
            let Some(id) = payload["walkthroughId"].as_str() else {
                return;
            };
            let status = payload["status"].as_str().unwrap_or_default();
            let was_active = s.active_walkthrough.as_ref().is_some_and(|d| d.id == id);
            if matches!(status, "capturing" | "paused") {
                begin_recording(s, id, status, tx);
            } else if matches!(status, "ready" | "completed" | "interrupted") {
                stop_recording(s, id, RecordingEnd::from_update(payload));
            }
            if let Some(b) = s.backend.clone() {
                b.refresh_walkthroughs();
                if was_active
                    || s.is_recording_walkthrough(id)
                    || s.selected_walkthrough
                        .as_ref()
                        .is_some_and(|d| d.id == id && !s.wt_deep.is_dirty(d))
                {
                    b.load_walkthrough_detail_full(id.to_owned());
                }
            }
        }
        "walkthrough:note" => {
            if let Some(id) = payload["walkthroughId"].as_str()
                && s.is_recording_walkthrough(id)
                && let Some(held) = payload["held"].as_bool()
            {
                s.walkthrough_ui.note_held = held;
                tx.wake_after(Duration::ZERO);
            }
        }
        "walkthrough:panel" => {
            if let Some(id) = payload["walkthroughId"].as_str()
                && s.is_recording_walkthrough(id)
            {
                let auto = payload["autoMode"].as_bool().unwrap_or(false);
                if let Some(detail) = &mut s.active_walkthrough {
                    detail.auto_mode = auto;
                }
                show_drawing_bar(s, id, auto);
                if payload["minimize"] == true {
                    crate::windows::main_window::put_away(s, id);
                }
            }
        }
        "walkthrough:stopped" => {
            if let Some(id) = payload["walkthroughId"].as_str() {
                stop_recording(s, id, RecordingEnd::Finishing);
            }
        }
        "snap:requested" => {
            if let Ok(req) = serde_json::from_value::<SnapRequest>(payload.clone())
                && let Some(b) = s.backend.clone()
            {
                b.answer_snap_request(s, req, tx);
            }
        }
        "snap:countdown" => {
            let secs = payload
                .get("seconds")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(255) as u8;
            s.wt_deep.snap_countdown_secs = secs;
            s.wt_deep.snap_countdown_id = if secs > 0 {
                payload.get("id").and_then(Value::as_str).map(str::to_owned)
            } else {
                None
            };
            tx.wake_after(Duration::ZERO);
        }
        "snap:error" => {
            if let Some(msg) = payload.get("message").and_then(Value::as_str) {
                s.wt_deep.ink_error = Some(msg.to_owned());
                s.toast(msg.to_owned(), ToastTone::Warning, tx);
            }
        }
        "openwhisper://settings-updated" => {
            if let Some(b) = s.backend.clone() {
                b.walkthrough_styles();
                let live = s.ink_session.as_ref().map(|ink| Arc::clone(&ink.live));
                if let Some(live) = live {
                    let prefs = b.controller().core_settings_snapshot().walkthroughs;
                    live.board().set_redact_style(prefs.snap_redact_style);
                    b.sync_ink_shortcuts(Some(live.id.clone()));
                }
            }
        }
        _ => {}
    }
}

impl BackendBridge {
    /// Start an interactive walkthrough passing the active AI write-up style (so held notes and
    /// automatic finish write-up work identically to the Tauri shell).
    pub fn start_walkthrough_with_style(
        self: &Arc<Self>,
        title: String,
        auto_mode: bool,
        writeup_style: Option<String>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.start_interactive_walkthrough(title, auto_mode, writeup_style)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    apply_live_detail(s, detail);
                    s.walkthrough_toast("Walkthrough capture started", tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    /// Interactive finish (`stop_interactive_walkthrough`): transcribes narration, runs AI write-up
    /// if enabled, copies/pastes according to settings, and presents the Walkthrough Ready card.
    pub fn finish_walkthrough(self: &Arc<Self>, id: String) {
        let finished_id = id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.stop_interactive_walkthrough(&id)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                if s.active_walkthrough
                    .as_ref()
                    .is_some_and(|d| d.id != finished_id)
                {
                    return;
                }
                s.wt_deep.finishing = false;
                match res {
                    Ok(detail_opt) => {
                        stop_recording(s, &finished_id, RecordingEnd::Closed);
                        if let Some(detail) = detail_opt {
                            let wid = detail.id.clone();
                            let ver = active_writeup_version(&detail);
                            let ids: Vec<String> =
                                detail.shots.iter().map(|sh| sh.id.clone()).collect();
                            let copied = detail.copied;
                            let fmt = detail.export_format.clone();
                            if !s.has_unsaved_walkthrough_edits() {
                                s.selected_walkthrough = Some(detail.clone());
                                s.wt_deep.sync_from_detail(&detail, true);
                            }
                            if let Some(b) = s.backend.clone() {
                                b.load_walkthrough_shot_thumbnails(wid.clone(), ids);
                                if ver > 1 {
                                    b.get_walkthrough_writeup_screenshots(wid.clone(), ver);
                                }
                                b.refresh_walkthroughs();
                                b.refresh_walkthrough_ready_async();
                                if let Some((pending_id, target)) =
                                    s.wt_deep.pending_auto_send.take()
                                    && pending_id == wid
                                {
                                    s.wt_deep.send_busy = true;
                                    s.wt_deep.ready_receipt_label =
                                        Some(format!("Sending to {}…", target.label));
                                    b.send_walkthrough_to_agent_checked(
                                        wid.clone(),
                                        ver,
                                        target.destination,
                                        target.display_name,
                                    );
                                }
                            }
                            if !(fmt == "agent_task" && s.settings.auto_paste) {
                                if copied == Some(true) {
                                    s.toast(
                                        copy_confirmation_message(
                                            crate::state_walkthrough::parse_copy_format(&fmt),
                                        ),
                                        ToastTone::Success,
                                        tx,
                                    );
                                } else if copied == Some(false) {
                                    s.toast(
                                        "Walkthrough saved. Try Copy again from Review.",
                                        ToastTone::Warning,
                                        tx,
                                    );
                                } else {
                                    s.toast("Walkthrough saved", ToastTone::Success, tx);
                                }
                            }
                        } else if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                        }
                    }
                    Err(err) => {
                        if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                        }
                        s.toast(
                            format!("Could not finish walkthrough: {err}"),
                            ToastTone::Danger,
                            tx,
                        );
                    }
                }
            },
        );
    }

    /// Save storyboard review edits or active write-up version/markdown edits via `update_walkthrough`.
    pub fn update_walkthrough(
        self: &Arc<Self>,
        id: String,
        patch: Value,
        toast_msg: Option<&'static str>,
        after: AfterWalkthroughSave,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_walkthrough(&id, patch)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.wt_deep.saving = false;
                match res {
                    Ok(Some(detail)) => {
                        let wid = detail.id.clone();
                        let ver = active_writeup_version(&detail);
                        s.selected_walkthrough = Some(detail.clone());
                        s.wt_deep.sync_from_detail(&detail, false);
                        s.wt_deep.last_export = None;
                        if let Some(msg) = toast_msg {
                            s.toast(msg, ToastTone::Success, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                            if ver > 1 {
                                b.get_walkthrough_writeup_screenshots(wid.clone(), ver);
                            }
                            match after {
                                AfterWalkthroughSave::None => {}
                                AfterWalkthroughSave::Copy { format, version } => {
                                    s.wt_deep.copy_busy = true;
                                    b.copy_walkthrough(wid, format, Some(version));
                                }
                                AfterWalkthroughSave::RegenerateWriteup {
                                    style,
                                    custom_prompt,
                                } => {
                                    let op = next_writeup_operation_id();
                                    s.walkthrough_writing = true;
                                    s.wt_deep.local_writeup_op = Some(op.clone());
                                    b.generate_walkthrough_writeup_op(
                                        wid,
                                        style,
                                        custom_prompt,
                                        op,
                                    );
                                }
                                AfterWalkthroughSave::SendToAgent {
                                    version,
                                    destination,
                                    display_name,
                                } => {
                                    s.wt_deep.send_busy = true;
                                    s.toast(
                                        format!("Sending to {display_name}…"),
                                        ToastTone::Info,
                                        tx,
                                    );
                                    b.send_walkthrough_to_agent_checked(
                                        wid,
                                        version,
                                        destination,
                                        display_name,
                                    );
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        s.toast("Walkthrough not found.", ToastTone::Warning, tx);
                    }
                    Err(err) => s.toast(
                        format!("Could not save walkthrough: {err}"),
                        ToastTone::Danger,
                        tx,
                    ),
                }
            },
        );
    }

    /// Execute an interrupted-draft recovery action (`Attach` WAV, `Resume`, or `Recover`).
    pub fn walkthrough_draft(
        self: &Arc<Self>,
        id: String,
        action: WalkthroughDraftAction,
        auto_mode: bool,
        writeup_style: Option<String>,
    ) {
        self.run_blocking(
            move |ctrl| match action {
                WalkthroughDraftAction::Attach => ow_app::adapters::pick_walkthrough_wav()?
                    .map(|source| {
                        ctrl.attach_walkthrough_audio(&id, &source)
                            .map_err(|e| e.to_string())
                    })
                    .transpose(),
                WalkthroughDraftAction::Resume => ctrl
                    .resume_walkthrough(&id, auto_mode, writeup_style)
                    .map(Some)
                    .map_err(|e| e.to_string()),
                WalkthroughDraftAction::Recover => {
                    ctrl.recover_walkthrough(&id).map_err(|e| e.to_string())
                }
            },
            move |s, tx, res| {
                s.wt_deep.draft_busy = None;
                match res {
                    Ok(Some(detail)) => {
                        s.wt_deep.draft_error = None;
                        s.wt_deep.draft_delete_confirm = false;
                        let wid = detail.id.clone();
                        let ids: Vec<String> =
                            detail.shots.iter().map(|sh| sh.id.clone()).collect();
                        let status = detail.status.clone();
                        s.selected_walkthrough = Some(detail.clone());
                        s.wt_deep.sync_from_detail(&detail, status == "ready");
                        if status == "capturing" {
                            s.walkthrough_ui.elapsed_secs = detail.duration_sec as f32;
                            apply_live_detail(s, detail);
                            s.wt_deep.library_open = false;
                            s.page = Page::Walkthrough;
                            crate::windows::walkthrough_column::open(s, tx);
                            s.toast("Resumed walkthrough recording", ToastTone::Success, tx);
                        } else if status == "ready" {
                            s.toast("Walkthrough recovered", ToastTone::Success, tx);
                        } else {
                            s.toast("Recording WAV attached", ToastTone::Success, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                            b.load_walkthrough_shot_thumbnails(wid, ids);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        s.wt_deep.draft_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    /// Generate a versioned AI write-up with an explicit cancellable operation ID.
    pub fn generate_walkthrough_writeup_op(
        self: &Arc<Self>,
        id: String,
        style: String,
        custom_prompt: Option<String>,
        operation: String,
    ) {
        let style_label = style.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.generate_walkthrough_writeup_with_operation(
                    &id,
                    style,
                    custom_prompt,
                    operation,
                )
                .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.walkthrough_writing = false;
                s.wt_deep.local_writeup_op = None;
                s.wt_deep.writing_job = None;
                match res {
                    Ok(Some(detail)) => {
                        let wid = detail.id.clone();
                        let ver = active_writeup_version(&detail);
                        s.selected_walkthrough = Some(detail.clone());
                        s.wt_deep.sync_from_detail(&detail, false);
                        s.wt_deep.review_mode = ReviewViewMode::Writeup;
                        s.wt_deep.last_export = None;
                        if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                            if ver > 1 {
                                b.get_walkthrough_writeup_screenshots(wid, ver);
                            }
                        }
                        s.toast(
                            format!("Generated AI write-up ({style_label})"),
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Ok(None) => {
                        s.toast("Walkthrough not found.", ToastTone::Warning, tx);
                    }
                    Err(err) => {
                        if err == "canceled" {
                            s.toast(
                                "Write-up canceled. Your saved versions are unchanged.",
                                ToastTone::Info,
                                tx,
                            );
                        } else {
                            s.wt_deep.writing_error = Some(err.clone());
                            s.toast(format!("AI write-up failed: {err}"), ToastTone::Danger, tx);
                        }
                    }
                }
            },
        );
    }

    /// Cancel an active AI write-up operation.
    pub fn cancel_walkthrough_writeup(self: &Arc<Self>, id: String, operation: String) {
        self.run_blocking(
            move |ctrl| ctrl.cancel_walkthrough_writeup(&id, &operation),
            |s, tx, accepted| {
                if accepted && let Some(job) = &mut s.wt_deep.writing_job {
                    job.stopping = true;
                    let label = crate::state_walkthrough::writing_label(job);
                    s.walkthrough_ui.writing_label = Some(label.clone());
                    s.toast(label, ToastTone::Info, tx);
                }
            },
        );
    }

    /// Query the controller for any currently active AI write-up operation.
    pub fn get_walkthrough_writing(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.walkthrough_writing(),
            |s, _tx, job| {
                s.walkthrough_writing = job.is_some();
                s.walkthrough_ui.writing_label =
                    job.as_ref().map(crate::state_walkthrough::writing_label);
                s.wt_deep.writing_job = job;
            },
        );
    }

    /// Load saved + starter write-up styles and core walkthrough preferences.
    pub fn walkthrough_styles(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let prefs = ctrl.core_settings_snapshot().walkthroughs;
                let styles = load_styles(&prefs);
                (styles, prefs)
            },
            |s, _tx, (styles, prefs)| {
                s.wt_deep.styles = styles;
                s.wt_deep.styles_loaded = true;
                s.walkthrough_ui.auto_mode = prefs.walkthrough_auto_mode;
                s.walkthrough_ui.capture_delay_secs = prefs.walkthrough_capture_delay.min(30) as u8;
                s.walkthrough_ui.minimize_to_tray = prefs.walkthrough_minimize_to_tray;
                s.walkthrough_ui.follow_notes = prefs.walkthrough_write_up_notes;
                s.walkthrough_ui.writer_agent = prefs.walkthrough_write_up_agent;
                s.walkthrough_ui.writeup_prompt =
                    TextEdit::new(&prefs.walkthrough_write_up_instructions);
                s.walkthrough_ui.snap_mode =
                    format!("{:?}", prefs.walkthrough_snap_mode).to_ascii_lowercase();
            },
        );
    }

    /// Apply a `PromptEdit` (`Use` / `Save` / `Delete`) and optionally trigger a one-off Redo write-up.
    pub fn edit_walkthrough_prompt(
        self: &Arc<Self>,
        edit: PromptEdit,
        close_modal: bool,
        redo_run: Option<(String, String, String)>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.edit_walkthrough_prompt(edit)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(state) => {
                    s.wt_deep.styles = state.styles;
                    s.wt_deep.styles_loaded = true;
                    s.walkthrough_ui.writeup_prompt = TextEdit::new(&state.instructions);
                    if close_modal {
                        s.wt_deep.prompt_modal = None;
                    } else if let Some(pm) = &mut s.wt_deep.prompt_modal {
                        pm.saving = false;
                        pm.naming = false;
                        pm.deleting_confirm = false;
                        pm.error = None;
                        pm.name_input = TextEdit::new("");
                        pm.selected_style_id = crate::state_walkthrough::style_for_instructions(
                            &pm.instructions_input.text,
                            &s.wt_deep.styles,
                        )
                        .map(|st| st.id.clone());
                    }
                    if let Some((wid, style_name, custom_prompt)) = redo_run {
                        if let Some(b) = s.backend.clone() {
                            let op = next_writeup_operation_id();
                            s.walkthrough_writing = true;
                            s.wt_deep.local_writeup_op = Some(op.clone());
                            b.generate_walkthrough_writeup_op(
                                wid,
                                style_name,
                                Some(custom_prompt),
                                op,
                            );
                        }
                    } else {
                        s.toast("Saved write-up instructions", ToastTone::Success, tx);
                    }
                }
                Err(err) => {
                    if let Some(pm) = &mut s.wt_deep.prompt_modal {
                        pm.saving = false;
                        pm.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    /// Read the active walkthrough retention policy from the captures folder.
    pub fn walkthrough_retention(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.walkthrough_retention(),
            |s, _tx, policy| {
                s.wt_deep.retention = Some(policy);
            },
        );
    }

    /// Persist a new walkthrough retention policy and prune expired completed guides.
    pub fn set_walkthrough_retention(self: &Arc<Self>, expected: RetentionPolicy, days: u32) {
        self.run_blocking(
            move |ctrl| {
                let report = ctrl
                    .prune_walkthroughs(Some((&expected, days)))
                    .map_err(|e| e.to_string())?;
                let next_policy = ctrl.walkthrough_retention();
                let list = ctrl.list_walkthroughs();
                Ok::<_, String>((report, next_policy, list))
            },
            |s, tx, res| {
                s.wt_deep.library_loading = false;
                match res {
                    Ok((report, policy, list)) => {
                        s.wt_deep.retention = Some(policy);
                        s.walkthroughs = list;
                        let removed = report.removed.len();
                        let base = if removed > 0 {
                            format!(
                                "Removed {removed} expired walkthrough{}.",
                                if removed == 1 { "" } else { "s" }
                            )
                        } else {
                            "Retention updated.".to_owned()
                        };
                        let msg = if report.skipped > 0 {
                            format!(
                                "{base} Kept {} folders that could not be safely removed.",
                                report.skipped
                            )
                        } else {
                            base
                        };
                        let tone = if report.skipped > 0 {
                            ToastTone::Warning
                        } else {
                            ToastTone::Success
                        };
                        s.toast(msg, tone, tx);
                    }
                    Err(err) => s.toast(
                        format!("Could not update retention: {err}"),
                        ToastTone::Danger,
                        tx,
                    ),
                }
            },
        );
    }

    /// Load recent T3 Code threads (`ow_automation::actions::t3_code::recent_threads`) off the UI thread.
    pub fn walkthrough_send_threads(self: &Arc<Self>) {
        self.run_async(
            async move {
                let mut threads = t3_code::recent_threads().await?;
                threads.truncate(8);
                Ok::<_, String>(threads)
            },
            |s, _tx, res| {
                s.wt_deep.send_loading_threads = false;
                match res {
                    Ok(threads) => {
                        s.wt_deep.send_threads = threads;
                        s.wt_deep.send_threads_error = None;
                    }
                    Err(err) => {
                        s.wt_deep.send_threads.clear();
                        s.wt_deep.send_threads_error = Some(err);
                    }
                }
            },
        );
    }

    /// Refresh both send options (coding agents + T3 projects + recent folders) and T3 recent threads.
    pub fn open_walkthrough_send_picker(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        let bridge = Arc::clone(self);
        self.run_async(
            async move {
                ctrl.walkthrough_send_options()
                    .await
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.wt_deep.send_loading_options = false;
                match res {
                    Ok(opts) => {
                        let has_t3 = opts.t3;
                        s.walkthrough_ui.send_options = Some(opts);
                        s.wt_deep.send_error = None;
                        if has_t3 {
                            s.wt_deep.send_loading_threads = true;
                            bridge.walkthrough_send_threads();
                        }
                    }
                    Err(err) => {
                        s.wt_deep.send_error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    /// Pick a project folder via the OS dialog and immediately send the walkthrough to `target`.
    pub fn pick_walkthrough_send_folder(
        self: &Arc<Self>,
        target: String,
        display_name: String,
        id: String,
        version: u32,
    ) {
        self.run_blocking(
            |ctrl| ctrl.pick_folder().map_err(|e| e.to_string()),
            move |s, tx, res| match res {
                Ok(Some(folder)) => {
                    s.walkthrough_ui.send_folder_input = TextEdit::new(&folder);
                    if let Some(b) = s.backend.clone() {
                        s.wt_deep.send_busy = true;
                        s.toast(format!("Sending to {display_name}…"), ToastTone::Info, tx);
                        b.send_walkthrough_to_agent_checked(
                            id,
                            version,
                            WalkthroughSendDestination {
                                target,
                                folder,
                                thread_id: String::new(),
                                thread_title: String::new(),
                                remember: true,
                            },
                            display_name,
                        );
                    }
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    /// Send a walkthrough version to a selected coding agent or T3 Code thread.
    pub fn send_walkthrough_to_agent_checked(
        self: &Arc<Self>,
        id: String,
        version: u32,
        destination: WalkthroughSendDestination,
        display_name: String,
    ) {
        let ctrl = Arc::clone(self.controller());
        let remembered = crate::state_walkthrough::PinnedDeliveryTarget {
            label: if !destination.thread_title.trim().is_empty() {
                format!("{display_name} · {}", destination.thread_title.trim())
            } else if let Some(folder_name) = std::path::Path::new(&destination.folder)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
            {
                format!("{display_name} · {folder_name}")
            } else {
                display_name.clone()
            },
            display_name,
            destination: destination.clone(),
        };
        self.run_async(
            async move {
                ctrl.send_walkthrough_to_agent(id, version, destination)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.wt_deep.send_busy = false;
                s.wt_deep.send_selected_target = None;
                s.wt_deep.ready_send_target = None;
                s.walkthrough_ui.send_menu_open = false;
                match res {
                    Ok(msg) => {
                        s.wt_deep.last_sent_target = Some(remembered.clone());
                        if s.wt_deep.ready_receipt_label.is_some() {
                            s.wt_deep.ready_receipt_label =
                                Some(format!("Sent to {}", remembered.label));
                        }
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.send_open = false;
                            r.notice = Some((msg.clone(), false));
                        }
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.wt_deep.ready_receipt_label = None;
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.notice = Some((err.clone(), true));
                        }
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    /// Copy the walkthrough to the OS clipboard in the selected `WalkthroughCopyFormat`.
    pub fn copy_walkthrough(
        self: &Arc<Self>,
        id: String,
        format: WalkthroughCopyFormat,
        version: Option<u32>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.copy_walkthrough(&id, format, version)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.wt_deep.copy_busy = false;
                match res {
                    Ok(()) => {
                        let msg = copy_confirmation_message(format);
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.copy_format = copy_format_key(format).to_owned();
                            r.notice = Some((msg.clone(), false));
                        }
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => {
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.notice = Some((err.clone(), true));
                        }
                        s.toast(format!("Copy failed. {err}"), ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    /// Copy the Walkthrough Ready card reference (matching `copy_walkthrough_reference` / `copy_ready_reference`).
    pub fn copy_walkthrough_reference(self: &Arc<Self>, id: String, version: u32) {
        self.run_blocking(
            move |ctrl| {
                ctrl.copy_ready_reference(&id, version)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(()) => {
                    if let Some(r) = &mut s.walkthrough_ready {
                        r.notice = Some(("Reference copied.".to_owned(), false));
                    }
                    s.toast("Reference copied.", ToastTone::Success, tx);
                }
                Err(err) => {
                    if let Some(r) = &mut s.walkthrough_ready {
                        r.notice = Some((err.clone(), true));
                    }
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    /// Copy a specific walkthrough screenshot (full resolution image + file) to the OS clipboard.
    pub fn copy_walkthrough_screenshot(
        self: &Arc<Self>,
        id: String,
        version: u32,
        shot_id: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.copy_walkthrough_screenshot(&id, version, &shot_id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(()) => s.toast("Screenshot copied.", ToastTone::Success, tx),
                Err(err) => s.toast(
                    format!("Couldn't copy the screenshot. {err}"),
                    ToastTone::Danger,
                    tx,
                ),
            },
        );
    }

    /// Open a saved walkthrough document (`OpenPdf` / `OpenWord` / `OpenMarkdown`) or `Reveal` in OS file manager.
    pub fn open_walkthrough_document(
        self: &Arc<Self>,
        id: String,
        version: u32,
        action: WalkthroughDocumentAction,
        dismiss_ready: bool,
    ) {
        let id_for_dismiss = id.clone();
        self.run_blocking(
            move |ctrl| {
                let file = ctrl
                    .walkthrough_document_path(&id, version, action)
                    .map_err(|e| e.to_string())?;
                match action {
                    WalkthroughDocumentAction::Reveal => ow_app::logging::reveal(&file),
                    WalkthroughDocumentAction::OpenPdf
                    | WalkthroughDocumentAction::OpenWord
                    | WalkthroughDocumentAction::OpenMarkdown => {
                        ow_platform::launch::open_document(&file)
                    }
                }
            },
            move |s, tx, res| {
                s.wt_deep.copy_busy = false;
                match res {
                    Ok(()) => {
                        if dismiss_ready && let Some(b) = s.backend.clone() {
                            b.dismiss_walkthrough_ready(id_for_dismiss, version);
                        }
                    }
                    Err(err) => {
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.notice = Some((err.clone(), true));
                        }
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    /// Export a specific walkthrough version (`pdf`, `docx`, `markdown`) via `export_walkthrough_aligned`.
    pub fn export_walkthrough_version(
        self: &Arc<Self>,
        id: String,
        format: String,
        version: Option<u32>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.export_walkthrough_aligned(&id, &format, None, version)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.wt_deep.copy_busy = false;
                match res {
                    Ok(out) => {
                        let msg = format!(
                            "Exported {} ({}) to {}",
                            out.format.to_uppercase(),
                            format_bytes(out.bytes_written),
                            out.file_name
                        );
                        s.wt_deep.last_export = Some(out);
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(
                        format!("Walkthrough export failed: {err}"),
                        ToastTone::Danger,
                        tx,
                    ),
                }
            },
        );
    }

    /// Load a single walkthrough preview screenshot off the UI thread and insert into `s.media`.
    pub fn get_walkthrough_preview(
        self: &Arc<Self>,
        id: String,
        shot_id: Option<String>,
        thumbnail: bool,
        media_key: Option<String>,
    ) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let wid = id.clone();
                let sid = shot_id.clone();
                let shot = tokio::task::spawn_blocking(move || {
                    ctrl.walkthrough_preview_for_display(&wid, sid.as_deref(), thumbnail)
                })
                .await
                .ok()
                .flatten()?;
                let key = media_key.unwrap_or_else(|| shot.id.clone());
                let url = shot.image_data_url?;
                let bytes = decode_data_url(&url)?;
                let max_dim = if thumbnail { 640 } else { 1600 };
                let (w, h, rgba) =
                    rune::decode_rgba_scaled(bytes, max_dim, rune::ImageLimits::new())
                        .await
                        .ok()?;
                Some((key, w, h, rgba))
            },
            |s, _tx, decoded| {
                if let Some((key, w, h, rgba)) = decoded {
                    s.media.insert_rgba(key, w, h, rgba);
                }
            },
        );
    }

    /// Load a full-resolution walkthrough screenshot for the Screenshot Zoom Viewer modal.
    pub fn get_walkthrough_screenshot(
        self: &Arc<Self>,
        id: String,
        version: u32,
        shot_id: String,
        media_key: String,
    ) {
        let ctrl = Arc::clone(self.controller());
        let wid_check = id.clone();
        let sid_check = shot_id.clone();
        self.run_async(
            async move {
                let url = tokio::task::spawn_blocking(move || {
                    let detail = ctrl
                        .get_walkthrough_detail(&id)
                        .ok_or_else(|| "Walkthrough not found".to_owned())?;
                    detail
                        .screenshot_data_url(
                            &ctrl.save_folders().captures,
                            version,
                            &shot_id,
                            ow_app::adapters::encode_base64,
                        )
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                let bytes = decode_data_url(&url)
                    .ok_or_else(|| "Invalid screenshot image data.".to_owned())?;
                let (w, h, rgba) = rune::decode_rgba_scaled(bytes, 2400, rune::ImageLimits::new())
                    .await
                    .map_err(|e| format!("Screenshot decode failed: {e}"))?;
                Ok::<_, String>((media_key, w, h, rgba))
            },
            move |s, _tx, res| match res {
                Ok((key, w, h, rgba)) => {
                    s.media.insert_rgba(key, w, h, rgba);
                    if let Some(z) = &mut s.wt_deep.zoom_shot
                        && z.walkthrough_id == wid_check
                        && z.shot_id == sid_check
                    {
                        z.loading = false;
                        z.error = None;
                    }
                }
                Err(err) => {
                    if let Some(z) = &mut s.wt_deep.zoom_shot
                        && z.walkthrough_id == wid_check
                        && z.shot_id == sid_check
                    {
                        z.loading = false;
                        z.error = Some(err);
                    }
                }
            },
        );
    }

    /// Resolve screenshots referenced by a write-up version (including archived markup thumbnails).
    pub fn get_walkthrough_writeup_screenshots(self: &Arc<Self>, id: String, version: u32) {
        let ctrl = Arc::clone(self.controller());
        let id_out = id.clone();
        self.run_async(
            async move {
                let wid = id.clone();
                let shots = tokio::task::spawn_blocking(move || {
                    ctrl.walkthrough_writeup_screenshots(&wid, version)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                let mut decoded = Vec::new();
                for shot in &shots {
                    if let Some(url) = &shot.image_data_url
                        && let Some(bytes) = decode_data_url(url)
                        && let Ok((w, h, rgba)) =
                            rune::decode_rgba_scaled(bytes, 640, rune::ImageLimits::new()).await
                    {
                        decoded.push((format!("wu:{id}:{version}:{}", shot.id), w, h, rgba));
                    }
                }
                Ok::<_, String>((shots, decoded))
            },
            move |s, _tx, res| match res {
                Ok((shots, decoded)) => {
                    for (key, w, h, rgba) in decoded {
                        s.media.insert_rgba(key, w, h, rgba);
                    }
                    s.wt_deep
                        .writeup_screenshots
                        .insert((id_out, version), shots);
                    s.wt_deep.writeup_screenshots_error = None;
                }
                Err(err) => {
                    s.wt_deep.writeup_screenshots_error = Some(err);
                }
            },
        );
    }

    /// Load a walkthrough's full detail, sync review state, fetch thumbnails, write-up screenshots,
    /// and write-up styles off the UI thread.
    pub fn load_walkthrough_detail_full(self: &Arc<Self>, id: String) {
        let requested = id.clone();
        self.run_blocking(
            move |ctrl| ctrl.get_walkthrough_detail(&id),
            move |s, tx, detail_opt| {
                if let Some(detail) = &detail_opt
                    && matches!(detail.status.as_str(), "capturing" | "paused")
                {
                    // A completed or discarded capture must not reappear after a slow load.
                    if !s.is_recording_walkthrough(&requested) {
                        return;
                    }
                    s.active_walkthrough = Some(detail.clone());
                }
                // A later click or recording may have taken over while the disk read ran.
                let current = s
                    .wt_deep
                    .library_selected_id
                    .as_ref()
                    .or_else(|| s.selected_walkthrough.as_ref().map(|d| &d.id));
                if current != Some(&requested) {
                    return;
                }
                if let Some(detail) = detail_opt {
                    if s.selected_walkthrough
                        .as_ref()
                        .is_some_and(|d| d.id != requested)
                        && s.has_unsaved_walkthrough_edits()
                    {
                        s.wt_deep.library_selected_id =
                            s.selected_walkthrough.as_ref().map(|d| d.id.clone());
                        s.wt_deep.pending_library_action = Some(
                            crate::state_walkthrough::PendingLibraryAction::Select(requested),
                        );
                        return;
                    }
                    let wid = detail.id.clone();
                    let ver = active_writeup_version(&detail);
                    let ids: Vec<String> = detail.shots.iter().map(|sh| sh.id.clone()).collect();
                    let is_same = s.wt_deep.is_synced_with(&detail);
                    let keep_edits = is_same && s.has_unsaved_walkthrough_edits();
                    s.selected_walkthrough = Some(detail.clone());
                    if !keep_edits {
                        s.wt_deep.sync_from_detail(&detail, !is_same);
                    }
                    if let Some(b) = s.backend.clone() {
                        b.load_walkthrough_shot_thumbnails(wid.clone(), ids);
                        b.load_walkthrough_annotation(wid.clone());
                        if ver > 1 {
                            b.get_walkthrough_writeup_screenshots(wid, ver);
                        }
                        if !s.wt_deep.styles_loaded {
                            b.walkthrough_styles();
                        }
                    }
                } else {
                    s.wt_deep.library_selected_id =
                        s.selected_walkthrough.as_ref().map(|d| d.id.clone());
                    s.toast(
                        "Couldn't load that walkthrough. Refresh the library and try again.",
                        ToastTone::Warning,
                        tx,
                    );
                }
            },
        );
    }

    /// Pre-populate on-disk PDF/Word/Markdown paths so Review & Library document buttons support
    /// zero-blocking native OS `El::drag_out`.
    pub fn hydrate_review_documents(self: &Arc<Self>, id: String, version: u32) {
        let key = (id.clone(), version);
        self.run_blocking(
            move |ctrl| {
                let pdf = ctrl
                    .walkthrough_document_path(&id, version, WalkthroughDocumentAction::OpenPdf)
                    .ok();
                let docx = ctrl
                    .walkthrough_document_path(&id, version, WalkthroughDocumentAction::OpenWord)
                    .ok();
                let md = ctrl
                    .walkthrough_document_path(
                        &id,
                        version,
                        WalkthroughDocumentAction::OpenMarkdown,
                    )
                    .ok();
                (pdf, docx, md)
            },
            move |s, _, (pdf, docx, md)| {
                if s.wt_deep.review_doc_key.as_ref() != Some(&key) {
                    return;
                }
                s.wt_deep.review_pdf_path = pdf;
                s.wt_deep.review_docx_path = docx;
                s.wt_deep.review_md_path = md;
            },
        );
    }

    /// Load persisted walkthrough annotation (summary, notes, tags, external links).
    pub fn load_walkthrough_annotation(self: &Arc<Self>, id: String) {
        let id_match = id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.walkthrough_annotation(&id, None)
                    .map_err(|e| e.to_string())
            },
            move |s, _, res| {
                if let Ok(ann) = res
                    && s.selected_walkthrough
                        .as_ref()
                        .is_some_and(|w| w.id == id_match)
                {
                    s.wt_deep.review_annotation = ann;
                }
            },
        );
    }

    /// Open a walkthrough external reference link through the validated OS URL opener.
    pub fn open_walkthrough_reference(self: &Arc<Self>, id: String, url: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.open_walkthrough_reference(&id, &url)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    /// Inform the backend quit guard whether the Walkthrough review editor has unsaved edits.
    pub fn set_walkthrough_review_dirty(self: &Arc<Self>, dirty: bool) {
        self.controller().set_walkthrough_review_dirty(dirty);
    }

    /// Populate on-disk PDF/DOCX/MD paths (for native `El::drag_out`) and preview thumbnail for the
    /// Walkthrough Ready floating card.
    pub fn hydrate_walkthrough_ready(self: &Arc<Self>, id: String, version: u32) {
        let ctrl = Arc::clone(self.controller());
        let id_check = id.clone();
        self.run_async(
            async move {
                let wid = id.clone();
                let (pdf, docx, md, thumb_url) = tokio::task::spawn_blocking(move || {
                    let pdf = ctrl
                        .walkthrough_document_path(
                            &wid,
                            version,
                            WalkthroughDocumentAction::OpenPdf,
                        )
                        .ok();
                    let docx = ctrl
                        .walkthrough_document_path(
                            &wid,
                            version,
                            WalkthroughDocumentAction::OpenWord,
                        )
                        .ok();
                    let md = ctrl
                        .walkthrough_document_path(
                            &wid,
                            version,
                            WalkthroughDocumentAction::OpenMarkdown,
                        )
                        .ok();
                    let thumb_url = ctrl
                        .walkthrough_preview_for_display(&wid, None, true)
                        .and_then(|sh| sh.image_data_url);
                    (pdf, docx, md, thumb_url)
                })
                .await
                .unwrap_or((None, None, None, None));

                let thumb = if let Some(url) = thumb_url
                    && let Some(bytes) = decode_data_url(&url)
                {
                    rune::decode_rgba_scaled(bytes, 360, rune::ImageLimits::new())
                        .await
                        .ok()
                } else {
                    None
                };
                (pdf, docx, md, thumb)
            },
            move |s, _tx, (pdf, docx, md, thumb)| {
                if let Some(r) = &mut s.walkthrough_ready
                    && r.card.id == id_check
                    && r.card.version == version
                {
                    if let Some((w, h, rgba)) = thumb {
                        s.media.insert_rgba("wt-ready-thumb", w, h, rgba);
                    }
                    r.pdf_path = pdf;
                    r.docx_path = docx;
                    r.md_path = md;
                    s.wt_deep.ready_hydrated_key = Some((id_check, version));
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Backend-synced Snap & Live Ink Actions
    // -------------------------------------------------------------------------

    /// Trigger a walkthrough screenshot request through `AppController::request_snap`.
    pub fn request_walkthrough_snap(
        self: &Arc<Self>,
        id: String,
        mode: Option<WalkthroughSnapMode>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.request_snap(SnapSource::Panel, Some(&id), mode)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    /// Take the live drawing's own screenshot when the bar is up, or open the picker.
    pub fn answer_snap_request(
        self: &Arc<Self>,
        s: &mut AppState,
        req: SnapRequest,
        tx: &mut rune::Tx,
    ) {
        if s.snap_session.is_some() {
            if let Some(id) = &req.walkthrough_id {
                crate::windows::snap::keep_for_guide(s, id, tx);
            }
            return;
        }
        if crate::windows::ink::route(s, &req, tx) {
            SNAP_COUNTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
        } else {
            self.handle_snap_request(req);
        }
    }

    /// Execute a `snap:requested` event natively in Rune (Region / Window / Screen / Delayed 3s).
    pub fn handle_snap_request(self: &Arc<Self>, req: SnapRequest) {
        let gen_token = SNAP_COUNTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let ctrl = Arc::clone(self.controller());
        let bridge = Arc::clone(self);
        let delayed = req.mode == WalkthroughSnapMode::Delayed;

        self.run_async(
            async move {
                if delayed {
                    for secs in (1..=3u8).rev() {
                        if SNAP_COUNTDOWN_GEN.load(Ordering::SeqCst) != gen_token {
                            return;
                        }
                        let wid = req.walkthrough_id.clone();
                        bridge.update_ui(move |s, tx| {
                            s.wt_deep.snap_countdown_secs = secs;
                            s.wt_deep.snap_countdown_id = wid;
                            tx.wake_after(Duration::ZERO);
                        });
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    if SNAP_COUNTDOWN_GEN.load(Ordering::SeqCst) != gen_token {
                        return;
                    }
                    bridge.update_ui(|s, tx| {
                        s.wt_deep.snap_countdown_secs = 0;
                        s.wt_deep.snap_countdown_id = None;
                        tx.wake_after(Duration::ZERO);
                    });
                }

                // Direct Screen / Window walkthrough shots capture immediately without opening picker.
                if let Some(wt_id) = req.walkthrough_id.clone()
                    && matches!(
                        req.mode,
                        WalkthroughSnapMode::Screen | WalkthroughSnapMode::Window
                    )
                {
                    let c = Arc::clone(&ctrl);
                    let mode = req.mode;
                    let src = req.source;
                    let wid = wt_id.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        let displays = collect_displays(&c);
                        let primary = displays
                            .first()
                            .ok_or_else(|| "No screen is available to capture.".to_owned())?;
                        let rect = if mode == WalkthroughSnapMode::Window {
                            let windows = collect_windows(&c);
                            let pointer = Point::new(
                                primary.bounds.x + primary.bounds.width / 2,
                                primary.bounds.y + primary.bounds.height / 2,
                            );
                            let found = if captures_own_windows(&c) {
                                let bounds: Vec<Rect> = displays.iter().map(|d| d.bounds).collect();
                                front_window_on_any_display(&bounds, &windows)
                            } else {
                                window_crop(primary.bounds, pointer, src, &windows)
                            };
                            found.ok_or_else(|| {
                                "No window found on this screen. Choose Region to select an area."
                                    .to_owned()
                            })?
                        } else {
                            primary.bounds
                        };
                        c.capture_live_shot(&wid, Some(snap_rect_to_region(rect)))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);

                    bridge.update_ui(move |s, tx| match result {
                        Ok(detail) => captured(s, detail, tx),
                        Err(err) => s.toast(err, ToastTone::Warning, tx),
                    });
                    return;
                }

                // Region / Delayed / Standalone: freeze primary screen + gather display/window metadata.
                let c = Arc::clone(&ctrl);
                let captured = tokio::task::spawn_blocking(move || {
                    let displays = collect_displays(&c);
                    let primary_bounds = displays.first().map(|d| d.bounds);
                    let windows = collect_windows(&c);
                    let targets = primary_bounds
                        .map(|b| compute_window_targets(b, &windows))
                        .unwrap_or_default();
                    let region = primary_bounds.map(snap_rect_to_region);
                    let img = c.capture_frame(region).map_err(|e| e.to_string())?;
                    let snap_to_edges = c.core_settings_snapshot().walkthroughs.snap_to_edges;
                    Ok::<_, String>((
                        img.width,
                        img.height,
                        img.pixels,
                        displays,
                        targets,
                        snap_to_edges,
                    ))
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);

                let destination = match req.walkthrough_id {
                    Some(walkthrough_id) => SnapDestination::WalkthroughShot {
                        walkthrough_id,
                        shot_id: None,
                    },
                    None => SnapDestination::Standalone,
                };
                bridge.update_ui(move |s, tx| match captured {
                    Ok((w, h, rgba, displays, targets, snap_to_edges)) => {
                        if SNAP_COUNTDOWN_GEN.load(Ordering::SeqCst) != gen_token
                            || matches!(&destination, SnapDestination::WalkthroughShot {walkthrough_id, ..}
                                if !s.is_recording_walkthrough(walkthrough_id) || s.wt_deep.finishing) {
                            return;
                        }
                        let cached = CachedImage::from_rgba(w, h, rgba);
                        let mut session = SnapSessionState::new(destination, cached, false);
                        session.snapping = snap_to_edges;
                        s.snap_session = Some(session);
                        s.wt_deep.snap_displays = displays;
                        s.wt_deep.snap_selected_display = 0;
                        s.wt_deep.snap_window_targets = targets;
                        s.wt_deep.snap_meeting_target = None;
                        s.wt_deep.snap_ready_emitted = true;
                        crate::windows::snap::open(s, tx);
                    }
                    Err(err) => s.toast(
                        format!("Screen capture failed: {err}"),
                        ToastTone::Danger,
                        tx,
                    ),
                });
            },
            |_, _, ()| {},
        );
    }

    /// Cancel any active 3-second Snap countdown.
    pub fn cancel_snap_countdown(self: &Arc<Self>, _id: String) {
        SNAP_COUNTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
        self.update_ui(|s, tx| {
            s.wt_deep.snap_countdown_secs = 0;
            s.wt_deep.snap_countdown_id = None;
            crate::windows::ink::cancel_countdown(s);
            tx.wake_after(Duration::ZERO);
        });
    }

    /// Start a real backend-tracked meeting screenshot capture in the interactive Snap picker
    /// via `begin_meeting_screenshot`.
    pub fn open_meeting_snap_picker(self: &Arc<Self>, meeting_id: String) {
        let mid = meeting_id.clone();
        self.run_blocking(
            move |ctrl| {
                let target = ctrl
                    .begin_meeting_screenshot(&meeting_id)
                    .map_err(|e| e.to_string())?;
                let displays = collect_displays(&ctrl);
                let primary_bounds = displays.first().map(|d| d.bounds);
                let windows = collect_windows(&ctrl);
                let targets = primary_bounds
                    .map(|b| compute_window_targets(b, &windows))
                    .unwrap_or_default();
                let img = ctrl
                    .capture_frame(primary_bounds.map(snap_rect_to_region))
                    .map_err(|e| e.to_string())?;
                let snap_to_edges = ctrl.core_settings_snapshot().walkthroughs.snap_to_edges;
                Ok::<_, String>((
                    target,
                    img.width,
                    img.height,
                    img.pixels,
                    displays,
                    targets,
                    snap_to_edges,
                ))
            },
            move |s, tx, res| match res {
                Ok((target, w, h, rgba, displays, targets, snap_to_edges)) => {
                    let cached = CachedImage::from_rgba(w, h, rgba);
                    let mut session = SnapSessionState::new(
                        SnapDestination::MeetingScreenshot { meeting_id: mid },
                        cached,
                        false,
                    );
                    session.snapping = snap_to_edges;
                    s.snap_session = Some(session);
                    s.wt_deep.snap_meeting_target = Some(target);
                    s.wt_deep.snap_displays = displays;
                    s.wt_deep.snap_selected_display = 0;
                    s.wt_deep.snap_window_targets = targets;
                    s.wt_deep.snap_ready_emitted = true;
                    crate::windows::snap::open(s, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    /// Switch the active display monitor inside the Snap picker and capture its frozen frame.
    pub fn choose_snap_screen(self: &Arc<Self>, display_index: usize) {
        self.run_blocking(
            move |ctrl| {
                let displays = collect_displays(&ctrl);
                let picked = displays
                    .get(display_index)
                    .or_else(|| displays.first())
                    .cloned()
                    .ok_or_else(|| "Selected monitor is no longer available.".to_owned())?;
                let windows = collect_windows(&ctrl);
                let targets = compute_window_targets(picked.bounds, &windows);
                let img = ctrl
                    .capture_frame(Some(snap_rect_to_region(picked.bounds)))
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>((
                    picked.index,
                    img.width,
                    img.height,
                    img.pixels,
                    displays,
                    targets,
                ))
            },
            |s, tx, res| match res {
                Ok((idx, w, h, rgba, displays, targets)) => {
                    let cached = CachedImage::from_rgba(w, h, rgba);
                    if let Some(sn) = &mut s.snap_session {
                        sn.original_frame = cached.clone();
                        sn.frame = cached;
                        sn.has_selection = false;
                        sn.selection = [0.12, 0.12, 0.76, 0.74];
                    }
                    s.wt_deep.snap_displays = displays;
                    s.wt_deep.snap_selected_display = idx;
                    s.wt_deep.snap_window_targets = targets;
                    tx.wake_after(Duration::ZERO);
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    /// Synchronize snap picker readiness & `snap_to_edges` setting with `AppController`.
    pub fn snap_ready(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.core_settings_snapshot().walkthroughs.snap_to_edges,
            |s, _tx, snap_to_edges| {
                s.wt_deep.snap_ready_emitted = true;
                if let Some(sn) = &mut s.snap_session {
                    sn.snapping = snap_to_edges;
                }
            },
        );
    }

    /// Commit or cancel a Snap session (`keep_snap`, `save_walkthrough_shot_markup`,
    /// `keep_meeting_screenshot`, or real OS image clipboard for Standalone).
    pub fn close_snap(
        self: &Arc<Self>,
        destination: Option<SnapDestination>,
        png_data_url: Option<String>,
        summary: String,
        meeting_target: Option<ScreenshotTarget>,
    ) {
        let Some(url) = png_data_url else {
            self.update_ui(|s, _tx| {
                s.wt_deep.snap_meeting_target = None;
                s.wt_deep.snap_ready_emitted = false;
            });
            return;
        };

        match destination {
            Some(SnapDestination::WalkthroughShot {
                walkthrough_id,
                shot_id: Some(shot_id),
            }) => {
                self.save_walkthrough_shot_markup(walkthrough_id, shot_id, url, summary);
            }
            Some(SnapDestination::WalkthroughShot {
                walkthrough_id,
                shot_id: None,
            }) => {
                self.capture_walkthrough_shot_from_png(walkthrough_id, url);
            }
            Some(SnapDestination::MeetingScreenshot { meeting_id }) => {
                self.run_blocking(
                    move |ctrl| {
                        let png = decode_data_url(&url)
                            .ok_or_else(|| "Expected a PNG screenshot.".to_owned())?;
                        let target = match meeting_target {
                            Some(t) => t,
                            None => ctrl
                                .begin_meeting_screenshot(&meeting_id)
                                .map_err(|e| e.to_string())?,
                        };
                        let shot = ctrl
                            .keep_meeting_screenshot(&target, &png)
                            .map_err(|e| e.to_string())?;
                        Ok::<_, String>((meeting_id, shot))
                    },
                    |s, tx, res| {
                        s.wt_deep.snap_meeting_target = None;
                        s.wt_deep.snap_ready_emitted = false;
                        match res {
                            Ok((_mid, shot)) => {
                                s.toast(
                                    format!("Saved meeting screenshot ({})", shot.id),
                                    ToastTone::Success,
                                    tx,
                                );
                            }
                            Err(err) => s.toast(err, ToastTone::Danger, tx),
                        }
                    },
                );
            }
            Some(SnapDestination::Standalone) | None => {
                self.run_blocking(
                    move |ctrl| {
                        let png = decode_data_url(&url)
                            .ok_or_else(|| "Expected a PNG screenshot.".to_owned())?;
                        let path = ow_walkthrough::storage::new_screenshot_path(
                            &ctrl.save_folders().captures,
                            chrono::Local::now(),
                        )
                        .map_err(|e| e.to_string())?;
                        if let Some(parent) = path.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        ow_walkthrough::storage::atomic_write_bytes(&path, &png)
                            .map_err(|e| e.to_string())?;
                        let clip = ow_platform::clipboard::default_clipboard();
                        clip.write_image_file(&path, &png)
                            .map_err(|e| e.to_string())?;
                        Ok::<_, String>(path)
                    },
                    |s, tx, res| {
                        s.wt_deep.snap_ready_emitted = false;
                        match res {
                            Ok(_) => {
                                s.toast("Snapshot copied to clipboard", ToastTone::Success, tx)
                            }
                            Err(err) => s.toast(err, ToastTone::Warning, tx),
                        }
                    },
                );
            }
        }
    }

    /// Show the drawing bar for a recording, or on its own with [`crate::live_ink::STANDALONE`].
    pub fn open_live_ink_session(self: &Arc<Self>, id: String, auto: bool) {
        self.run_blocking(
            move |ctrl| {
                let prefs = ctrl.core_settings_snapshot().walkthroughs;
                let displays = drawing_displays(&ctrl);
                let controller = Arc::downgrade(&ctrl);
                (!displays.is_empty())
                    .then(|| Arc::new(LiveInk::new(id, displays, auto, prefs, controller)))
            },
            |s, tx, live| {
                let Some(live) = live else {
                    s.toast("No screen is available to draw on.", ToastTone::Warning, tx);
                    return;
                };
                let over = !live.standalone() && !s.is_recording_walkthrough(&live.id);
                let shown = s
                    .ink_session
                    .as_ref()
                    .is_some_and(|ink| ink.live.id == live.id);
                if !over && !shown {
                    crate::windows::ink::begin(s, live, tx);
                }
            },
        );
    }

    /// Take the screenshot that is due, or clear marks whose time is up.
    pub fn run_live_ink(self: &Arc<Self>, live: Arc<LiveInk>) {
        self.run_blocking(
            move |_| live.work(),
            |s, tx, taken| {
                if let Some(taken) = taken {
                    apply_taken(s, taken, tx);
                }
                tx.wake_after(Duration::ZERO);
            },
        );
    }

    /// Look up the windows a tool can pick or snap to.
    pub fn refresh_ink_targets(self: &Arc<Self>, live: Arc<LiveInk>) {
        self.run_blocking(
            move |ctrl| {
                let windows = collect_windows(&ctrl);
                for display in &mut live.board().displays {
                    display.targets = compute_window_targets(display.bounds, &windows);
                }
            },
            |_, tx, ()| tx.wake_after(Duration::ZERO),
        );
    }

    pub fn refresh_ink_displays(self: &Arc<Self>, live: Arc<LiveInk>) {
        self.run_check(
            move |ctrl| {
                let next = drawing_displays(&ctrl);
                let now = live.now();
                let mut board = live.board();
                !next.is_empty() && !board.busy && board.update_displays(next, now)
            },
            |s, tx, changed| {
                if changed {
                    crate::windows::ink::displays_changed(s);
                    tx.wake_after(Duration::ZERO);
                }
                changed
            },
        );
    }

    /// Persist a Live Drawing toolbar setting (`Keep`, `Infill`, `RedactStyle`, `SnapEdges`, `Delay`)
    /// through `AppController::commit_core_settings`.
    pub fn live_drawing_action(self: &Arc<Self>, action: LiveDrawingAction) {
        self.run_blocking(
            move |ctrl| {
                ctrl.commit_core_settings(|current| {
                    let mut next = current.clone();
                    action
                        .change_setting(&mut next.walkthroughs)
                        .map_err(|e| ControllerError::InvalidInput(e.into()))?;
                    Ok(next)
                })
                .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.wt_deep.ink_error = Some(err.clone());
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    /// Photograph a display as Blur or Pixelate will leave it, to show inside a mark.
    pub fn load_ink_cover(
        self: &Arc<Self>,
        screen: usize,
        bounds: Rect,
        scale: f64,
        style: SnapRedactStyle,
    ) {
        self.run_blocking(
            move |ctrl| {
                let mut frame = ctrl
                    .capture_frame(Some(snap_rect_to_region(bounds)))
                    .map_err(|e| e.to_string())?;
                let whole = Annotation::Redact {
                    start: PointF::new(0.0, 0.0),
                    end: PointF::new(
                        f64::from(frame.width) / scale,
                        f64::from(frame.height) / scale,
                    ),
                    style,
                };
                paint_annotations(&mut frame, &[whole], scale, PointF::new(0.0, 0.0));
                Ok::<_, String>(frame)
            },
            move |s, _, frame| {
                if let Ok(frame) = frame
                    && s.ink_session.is_some()
                {
                    let key = cover_key(screen, style);
                    s.media
                        .insert_rgba(key, frame.width, frame.height, frame.pixels);
                }
            },
        );
    }
}

/// Helper to build a JSON patch for switching the active write-up version.
#[must_use]
pub fn active_version_patch(version: u32) -> Value {
    json!({ "activeWriteupVersion": version })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_preserves_the_original_pixels_and_rejects_corrupt_data() {
        let original = CachedImage::from_rgba(1024, 42, vec![91; 1024 * 42 * 4]);
        let image = decode_markup_frame(&original.to_png_data_url().unwrap()).unwrap();
        assert_eq!((image.width, image.height), (1024, 42));
        assert_eq!(image.rgba, original.rgba);
        assert!(decode_markup_frame("data:image/png;base64,AAAA").is_err());
    }

    fn win(title: &str, frame: Rect, capture_own: bool) -> WindowInfo {
        WindowInfo {
            id: 1,
            title: title.into(),
            frame,
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: skips_capture(title, capture_own),
        }
    }

    #[test]
    fn own_windows_are_capture_targets_only_when_developer_option_is_on() {
        let left = Rect::new(-2560, 0, 2560, 1440);
        let primary = Rect::new(0, 0, 1920, 1080);
        let app = Rect::new(-2200, 100, 1220, 760);
        let desktop = |own| {
            vec![
                win(
                    "RustyWhisper Walkthrough",
                    Rect::new(1574, 216, 328, 648),
                    own,
                ),
                win("RustyWhisper Live Ink", primary, own),
                win(
                    "RustyWhisper Walkthrough Ready",
                    Rect::new(1482, 832, 420, 230),
                    own,
                ),
                win("RustyWhisper", app, own),
                win("Editor", Rect::new(0, 0, 1000, 800), own),
            ]
        };

        let on = desktop(true);
        assert_eq!(
            front_window_on_any_display(&[primary, left], &on),
            Some(app)
        );
        assert!(window_targets(left, &on).contains(&app));

        let off = desktop(false);
        assert!(window_targets(left, &off).is_empty());
        assert_eq!(
            window_crop(primary, Point::new(960, 540), SnapSource::Panel, &off),
            Some(Rect::new(0, 0, 1000, 800))
        );
    }

    #[test]
    fn capture_tools_are_never_capture_targets() {
        for title in CAPTURE_TOOL_TITLES {
            assert!(skips_capture(title, true) && skips_capture(title, false));
        }
        assert!(!skips_capture("RustyWhisper Scratchpad", true));
        assert!(!skips_capture("OpenWhisper-RS - Editor", false));
    }
}
