//! Tauri v2 system tray icon and desktop menu wiring for OpenWhisper.
//!
//! Exposes standard desktop quick actions without putting any business logic in `src-tauri`:
//! Show/Hide, Start/Stop Recording, Copy original of last dictation, Start/Finish Walkthrough,
//! Take Screenshot, Start/End Meeting, Open Meeting Dashboard, Scratchpad, Stats, Settings, Quit.

use std::sync::{Arc, Mutex};

use ow_automation::actions::runtime::LinkOpener;
use ow_core::MeetingState;
use ow_core::tray::Activity;
use serde_json::json;
use tauri::menu::{
    CheckMenuItem, CheckMenuItemBuilder, Menu, MenuBuilder, MenuItem, MenuItemBuilder,
    PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};
use tracing::warn;

use crate::adapters::OsLinkOpener;
use crate::controller::AppController;
use crate::windows::{
    SecondaryWindowKind, navigate_main_window, show_main_window, show_secondary_window,
    toggle_main_window,
};

pub const TRAY_ID: &str = "openwhisper-tray";
pub const MENU_SHOW_HIDE: &str = "tray_show_hide";
pub const MENU_TOGGLE_RECORDING: &str = "tray_toggle_recording";
pub const MENU_COPY_LAST_RAW: &str = "tray_copy_last_raw";
pub const MENU_START_WALKTHROUGH: &str = "tray_start_walkthrough";
pub const MENU_TAKE_SCREENSHOT: &str = "tray_take_screenshot";
pub const MENU_TOGGLE_MEETING: &str = "tray_toggle_meeting";
pub const MENU_OPEN_MEETING_DASHBOARD: &str = "tray_open_meeting_dashboard";
pub const MENU_SCRATCHPAD: &str = "tray_scratchpad";
pub const MENU_SHARE: &str = "tray_share";
const MENU_HOST_MODE: &str = "tray_host_mode";
const MENU_UPDATE: &str = "tray_update";
pub const MENU_STATS: &str = "tray_stats";
/// Followed by a language code.
const MENU_LANGUAGE: &str = "tray_language:";
pub const MENU_SETTINGS: &str = "tray_settings";
pub const MENU_QUIT: &str = "tray_quit";

struct TrayMenuHandles {
    state: Mutex<TrayState>,
    menu: Menu<Wry>,
    update: MenuItem<Wry>,
    host_mode: CheckMenuItem<Wry>,
    languages: Submenu<Wry>,
    /// What `languages` lists now, by code.
    listed: Mutex<Vec<(String, CheckMenuItem<Wry>)>>,
    share: CheckMenuItem<Wry>,
    dashboard: MenuItem<Wry>,
    toggle_rec: MenuItem<Wry>,
    copy_raw: MenuItem<Wry>,
    walkthrough: MenuItem<Wry>,
    toggle_meeting: MenuItem<Wry>,
}

#[derive(Default)]
struct TrayState {
    starting: bool,
    activity: Activity,
    version: Option<String>,
}

impl TrayMenuHandles {
    fn state(&self) -> std::sync::MutexGuard<'_, TrayState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn set_tooltip(app: &AppHandle, handles: &TrayMenuHandles) -> tauri::Result<()> {
    if let Some(icon) = app.tray_by_id(TRAY_ID) {
        let tip = {
            let state = handles.state();
            state.activity.tooltip(state.version.as_deref())
        };
        icon.set_tooltip(Some(tip))?;
    }
    Ok(())
}

pub(crate) fn meeting_starting(app: &AppHandle, starting: bool) {
    if let Some(handles) = app.try_state::<TrayMenuHandles>() {
        handles.state().starting = starting;
        refresh_tray_labels(app);
    }
}

/// Install the OpenWhisper system tray icon and menu on `app`.
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show_hide =
        MenuItemBuilder::with_id(MENU_SHOW_HIDE, "Show / Hide RustyWhisper").build(app)?;
    let toggle_rec =
        MenuItemBuilder::with_id(MENU_TOGGLE_RECORDING, "Start Recording").build(app)?;
    let copy_raw = MenuItemBuilder::with_id(MENU_COPY_LAST_RAW, "Copy original of last dictation")
        .build(app)?;
    let start_wt =
        MenuItemBuilder::with_id(MENU_START_WALKTHROUGH, "Start Walkthrough").build(app)?;
    let take_shot = MenuItemBuilder::with_id(MENU_TAKE_SCREENSHOT, "Take Screenshot").build(app)?;
    let toggle_meeting =
        MenuItemBuilder::with_id(MENU_TOGGLE_MEETING, "Start Meeting").build(app)?;
    let open_dashboard =
        MenuItemBuilder::with_id(MENU_OPEN_MEETING_DASHBOARD, "Open Meeting Dashboard")
            .build(app)?;
    let scratchpad = MenuItemBuilder::with_id(MENU_SCRATCHPAD, "Scratchpad").build(app)?;
    let choose =
        MenuItemBuilder::with_id("tray_choose_languages", "Choose languages...").build(app)?;
    let languages = SubmenuBuilder::new(app, "Language")
        .separator()
        .item(&choose)
        .build()?;
    let share = CheckMenuItemBuilder::with_id(MENU_SHARE, "Share This Computer").build(app)?;
    let host_mode = CheckMenuItemBuilder::with_id(MENU_HOST_MODE, "Host Mode").build(app)?;
    let update = MenuItemBuilder::with_id(MENU_UPDATE, "Update…").build(app)?;
    let stats = MenuItemBuilder::with_id(MENU_STATS, "Stats").build(app)?;
    let settings = MenuItemBuilder::with_id(MENU_SETTINGS, "Settings...").build(app)?;
    let quit = MenuItemBuilder::with_id(MENU_QUIT, "Quit RustyWhisper").build(app)?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &show_hide,
            &sep1,
            &toggle_rec,
            &copy_raw,
            &languages,
            &sep2,
            &start_wt,
            &take_shot,
            &toggle_meeting,
            &open_dashboard,
            &scratchpad,
            &sep3,
            &stats,
            &settings,
            &quit,
        ])
        .build()?;
    let controller = app.state::<Arc<AppController>>();
    if !controller.client_only() {
        menu.insert(&host_mode, 11)?;
        menu.insert(&share, 12)?;
    }

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(controller.app_info().name)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            handle_tray_menu_event(app, event.id().as_ref());
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    app.manage(TrayMenuHandles {
        state: Mutex::default(),
        menu,
        update,
        host_mode,
        languages,
        listed: Mutex::default(),
        share,
        dashboard: open_dashboard,
        toggle_rec,
        copy_raw,
        walkthrough: start_wt,
        toggle_meeting,
    });
    refresh_tray_labels(app);
    refresh_original_availability(app);
    Ok(())
}

/// Match the main window's active release channel and notification preferences.
/// The menu can only open the update dialog. The updater selects and verifies its own asset.
pub(crate) fn sync_tray(app: &AppHandle, host: bool, version: Option<&str>) -> tauri::Result<()> {
    let Some(handles) = app.try_state::<TrayMenuHandles>() else {
        return Ok(());
    };
    handles.host_mode.set_checked(host)?;
    let shown = handles.menu.get(MENU_UPDATE).is_some();
    let version = version
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 64);
    if let Some(version) = version {
        handles.update.set_text(format!("Update to {version}…"))?;
        if !shown {
            handles.menu.insert(
                &handles.update,
                handles.menu.items()?.len().saturating_sub(1),
            )?;
        }
    } else if shown {
        handles.menu.remove(&handles.update)?;
    }
    handles.state().version = version.map(str::to_owned);
    set_tooltip(app, &handles)
}

/// Only History changes require a lookup, never audio levels or tray clicks.
pub(crate) fn refresh_original_availability(app: &AppHandle) {
    if let (Some(handles), Some(ctrl)) = (
        app.try_state::<TrayMenuHandles>(),
        app.try_state::<Arc<AppController>>(),
    ) {
        let _ = handles.copy_raw.set_enabled(ctrl.can_copy_last_original());
    }
}

fn capture(
    ctrl: &AppController,
    handles: &TrayMenuHandles,
) -> (Activity, Option<String>, Option<String>) {
    let engine = ctrl.meeting_engine();
    let meeting_id = engine.active_meeting_id();
    let mut phase = engine.lifecycle_state();
    let jobs = ctrl.refinalize_coordinator().in_flight_ids();
    if handles.state().starting {
        phase = MeetingState::Starting;
    } else if meeting_id.as_ref().is_some_and(|id| jobs.contains(id)) {
        // The controller claims the live ID before releasing the audio devices.
        phase = MeetingState::Ending;
    }
    let guide = ctrl
        .list_walkthroughs()
        .into_iter()
        .find(|w| matches!(w.status.as_str(), "capturing" | "paused"))
        .map(|w| w.id);
    let activity = Activity::current(
        phase,
        guide.is_some(),
        ctrl.get_dictation_state(),
        !jobs.is_empty(),
    );
    (activity, meeting_id, guide)
}

/// Update dynamic system tray menu labels to match active dictation, meeting, and walkthrough state.
pub fn refresh_tray_labels(app: &AppHandle) {
    let Some(handles) = app.try_state::<TrayMenuHandles>() else {
        return;
    };
    let Some(ctrl) = app.try_state::<Arc<AppController>>() else {
        return;
    };

    let (activity, meeting, _) = capture(&ctrl, &handles);
    handles.state().activity = activity;
    let _ = set_tooltip(app, &handles);
    let _ = handles.toggle_rec.set_text(activity.primary_label());
    let _ = handles.toggle_rec.set_enabled(activity.primary_enabled());
    let writing = ctrl.walkthrough_writing();
    let wt_label = if let Some(job) = writing.as_ref().filter(|w| w.section.is_some()) {
        if job.stopping {
            "Stopping transcription..."
        } else {
            "Transcribing walkthrough..."
        }
    } else if let Some(job) = &writing {
        if job.stopping {
            "Stopping write-up..."
        } else {
            "Writing walkthrough..."
        }
    } else {
        "Start Walkthrough"
    };
    let _ = handles.walkthrough.set_text(wt_label);
    let _ = handles
        .walkthrough
        .set_enabled(writing.is_none() && activity.can_start_walkthrough());

    let meeting_label = if meeting.is_some() {
        "End Meeting"
    } else {
        "Start Meeting"
    };
    let _ = handles.toggle_meeting.set_text(meeting_label);
    let _ = handles
        .toggle_meeting
        .set_enabled(activity.meeting_enabled());
    let _ = handles.dashboard.set_enabled(
        ctrl.meeting_engine().is_active() || ctrl.get_server_statuses().meeting_dashboard.running,
    );
    let _ = handles
        .share
        .set_checked(ctrl.get_remote_status().host_mode_enabled);
    if let Err(err) = list_languages(app, &handles, &ctrl) {
        warn!("Could not update the tray's languages: {err}");
    }
}

/// List the user's dictation languages and mark the one in use.
fn list_languages(
    app: &AppHandle,
    handles: &TrayMenuHandles,
    ctrl: &AppController,
) -> tauri::Result<()> {
    let prefs = ctrl.dictation_preferences(&ctrl.core_settings_snapshot());
    let current = prefs.current();
    let mut languages = prefs.choices();
    let can_switch = languages.len() >= 2;
    if !can_switch {
        languages = vec![current.to_owned()];
    }
    let mut listed = handles
        .listed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !listed.iter().map(|(code, _)| code).eq(&languages) {
        for (_, item) in listed.drain(..) {
            handles.languages.remove(&item)?;
        }
        for code in languages {
            let id = format!("{MENU_LANGUAGE}{code}");
            let item = CheckMenuItemBuilder::with_id(id, ow_core::catalog::language_label(&code))
                .build(app)?;
            handles.languages.insert(&item, listed.len())?;
            listed.push((code, item));
        }
    }
    for (code, item) in listed.iter() {
        item.set_enabled(can_switch)?;
        item.set_checked(code.eq_ignore_ascii_case(current))?;
    }
    Ok(())
}

pub(crate) fn handle_tray_menu_event(app: &AppHandle, item_id: &str) {
    let controller = app.try_state::<Arc<AppController>>();

    match item_id {
        MENU_SHOW_HIDE => {
            let _ = toggle_main_window(app);
        }
        MENU_TOGGLE_RECORDING => {
            if let (Some(ctrl), Some(handles)) = (controller, app.try_state::<TrayMenuHandles>()) {
                // Starting capture may create an overlay on the main thread.
                let ctrl = Arc::clone(ctrl.inner());
                let app_clone = app.clone();
                let displayed = handles.state().activity;
                tauri::async_runtime::spawn_blocking(move || {
                    let handles = app_clone.state::<TrayMenuHandles>();
                    let (action, meeting, guide) = capture(&ctrl, &handles);
                    // A delayed Finish click must never start a recording.
                    if action != displayed {
                        refresh_tray_labels(&app_clone);
                        return;
                    }
                    let result = match (action, meeting, guide) {
                        (Activity::Meeting, Some(id), _) => ctrl.pause_meeting(&id).map(|_| ()),
                        (Activity::Paused, Some(id), _) => ctrl.resume_meeting(&id).map(|_| ()),
                        (Activity::Walkthrough, _, Some(id)) => {
                            ctrl.finish_walkthrough_capture(&id)
                        }
                        (Activity::Idle | Activity::Finalizing, _, _) => {
                            ctrl.start_dictation().map(|_| ())
                        }
                        (Activity::Recording, _, _) => ctrl.stop_dictation().map(|_| ()),
                        _ => return,
                    };
                    if let Err(err) = result {
                        warn!("Tray toggle recording failed: {err}");
                        ctrl.emit_ui_event(
                            "toast",
                            json!({"tone":"warning","message":err.to_string()}),
                        );
                    }
                    refresh_tray_labels(&app_clone);
                });
            }
        }
        MENU_COPY_LAST_RAW => {
            if let Some(ctrl) = controller {
                ctrl.copy_last_original();
            }
        }
        MENU_START_WALKTHROUGH | MENU_TAKE_SCREENSHOT => {
            if let Some(ctrl) = controller {
                let ctrl = Arc::clone(ctrl.inner());
                let start = item_id == MENU_START_WALKTHROUGH;
                tauri::async_runtime::spawn_blocking(move || {
                    let result = if start {
                        ctrl.start_walkthrough_with_preferences()
                    } else {
                        ctrl.request_snap(ow_walkthrough::snap_session::Source::Tray, None, None)
                    };
                    if let Err(err) = result {
                        ctrl.emit_ui_event(
                            "toast",
                            json!({"tone":"warning","message":err.to_string()}),
                        );
                    }
                });
            }
        }
        MENU_TOGGLE_MEETING => {
            if let (Some(ctrl), Some(handles)) = (controller, app.try_state::<TrayMenuHandles>()) {
                let ctrl_clone = Arc::clone(ctrl.inner());
                let app_clone = app.clone();
                let displayed = handles.state().activity;
                tauri::async_runtime::spawn(async move {
                    let (activity, id, _) =
                        capture(&ctrl_clone, &app_clone.state::<TrayMenuHandles>());
                    if activity != displayed || !activity.meeting_enabled() {
                        refresh_tray_labels(&app_clone);
                        return;
                    }
                    if let Some(active_id) = id {
                        if let Err(err) = ctrl_clone.stop_meeting(&active_id).await {
                            warn!("Tray stop_meeting failed: {err}");
                        }
                    } else if !ctrl_clone
                        .core_settings_snapshot()
                        .meetings
                        .meeting_setup_complete
                    {
                        navigate_main_window(&app_clone, "meeting_setup");
                    } else {
                        // Start transcript-only from tray (per-meeting AI insights always require
                        // explicit desktop consent, never silently enabled from tray).
                        if let Err(err) = ctrl_clone
                            .start_desktop_meeting("Live Meeting".to_owned(), false)
                            .await
                        {
                            warn!("Tray start_meeting failed: {err}");
                        }
                        navigate_main_window(&app_clone, "meetings");
                    }
                    refresh_tray_labels(&app_clone);
                });
            }
        }
        MENU_OPEN_MEETING_DASHBOARD => {
            if let Some(ctrl) = controller {
                let ctrl_clone = Arc::clone(ctrl.inner());
                let active_id = ctrl_clone
                    .meeting_engine()
                    .active_meeting_id()
                    .unwrap_or_default();
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    match ctrl_clone.open_meeting_dashboard(&active_id).await {
                        Ok(links) => {
                            if let Err(err) = OsLinkOpener.open_url(&links.host_url) {
                                warn!("Failed to open meeting dashboard URL: {err}");
                                navigate_main_window(&app_clone, "meetings");
                            }
                        }
                        Err(err) => {
                            warn!("Tray open_meeting_dashboard failed: {err}");
                            navigate_main_window(&app_clone, "meetings");
                        }
                    }
                });
            }
        }
        MENU_SCRATCHPAD => {
            let _ = show_secondary_window(app, SecondaryWindowKind::Scratchpad);
        }
        MENU_HOST_MODE => {
            // The window may decline to leave an unsaved review. Until it
            // accepts the change, undo the native menu's automatic toggle.
            if let (Some(handles), Some(ctrl)) = (app.try_state::<TrayMenuHandles>(), controller) {
                let host = ctrl.core_settings_snapshot().general.desktop_mode()
                    == ow_core::window_layout::DesktopMode::Host;
                let _ = handles.host_mode.set_checked(host);
            }
            navigate_main_window(app, "toggle_host_mode");
        }
        MENU_UPDATE => navigate_main_window(app, "updates"),
        MENU_SHARE => {
            if let Some(ctrl) = controller {
                let ctrl = Arc::clone(ctrl.inner());
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let sharing = ctrl.get_remote_status().host_mode_enabled;
                    if let Err(err) = ctrl.set_remote_host_mode(!sharing).await {
                        warn!("Tray could not change sharing: {err}");
                    }
                    // The system ticks the item by itself, right or wrong.
                    refresh_tray_labels(&app);
                });
            }
        }
        "tray_choose_languages" => {
            let _ = show_main_window(app);
            let _ = app.emit(
                "openwhisper://navigate",
                json!({"destination":"settings", "category":"voice_model"}),
            );
        }
        id if id.starts_with(MENU_LANGUAGE) => {
            if let Some(ctrl) = controller {
                ctrl.set_dictation_language(&id[MENU_LANGUAGE.len()..]);
                refresh_tray_labels(app);
            }
        }
        MENU_STATS => {
            navigate_main_window(app, "stats");
        }
        MENU_SETTINGS => {
            navigate_main_window(app, "settings");
        }
        MENU_QUIT => crate::windows::request_native_quit(app),
        other => {
            warn!(menu_id = other, "Unhandled tray menu action");
        }
    }
}
