//! Tauri v2 system tray icon and desktop menu wiring for OpenWhisper.
//!
//! Exposes standard desktop quick actions without putting any business logic in `src-tauri`:
//! Show/Hide, Start/Stop Recording, Copy original of last dictation, Start/Finish Walkthrough,
//! Take Screenshot, Start/End Meeting, Open Meeting Dashboard, Scratchpad, Stats, Settings, Quit.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ow_automation::actions::runtime::LinkOpener;
use ow_core::DictationState;
use serde_json::json;
use tauri::menu::{
    CheckMenuItem, CheckMenuItemBuilder, MenuBuilder, MenuItem, MenuItemBuilder,
    PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};
use tracing::{info, warn};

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
pub const MENU_STATS: &str = "tray_stats";
/// Followed by a language code.
const MENU_LANGUAGE: &str = "tray_language:";
pub const MENU_SETTINGS: &str = "tray_settings";
pub const MENU_QUIT: &str = "tray_quit";

const BUSY_QUIT_CONFIRM_WINDOW: Duration = Duration::from_secs(10);

struct TrayMenuHandles {
    languages: Submenu<Wry>,
    /// What `languages` lists now, by code.
    listed: Mutex<Vec<(String, CheckMenuItem<Wry>)>>,
    share: CheckMenuItem<Wry>,
    dashboard: MenuItem<Wry>,
    toggle_rec: MenuItem<Wry>,
    copy_raw: MenuItem<Wry>,
    walkthrough: MenuItem<Wry>,
    toggle_meeting: MenuItem<Wry>,
    last_busy_quit_click: Mutex<Option<Instant>>,
}

/// Install the OpenWhisper system tray icon and menu on `app`.
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show_hide =
        MenuItemBuilder::with_id(MENU_SHOW_HIDE, "Show / Hide OpenWhisper").build(app)?;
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
    let stats = MenuItemBuilder::with_id(MENU_STATS, "Stats").build(app)?;
    let settings = MenuItemBuilder::with_id(MENU_SETTINGS, "Settings...").build(app)?;
    let quit = MenuItemBuilder::with_id(MENU_QUIT, "Quit OpenWhisper").build(app)?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;

    let menu = MenuBuilder::new(app).items(&[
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
    ]);
    let client = ow_platform::edition::client_only();
    let menu = if client { menu } else { menu.item(&share) };
    let menu = menu.items(&[&stats, &settings, &quit]).build()?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(if client {
            "OpenWhisper Client"
        } else {
            "OpenWhisper"
        })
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
                let _ = toggle_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    app.manage(TrayMenuHandles {
        languages,
        listed: Mutex::default(),
        share,
        dashboard: open_dashboard,
        toggle_rec,
        copy_raw,
        walkthrough: start_wt,
        toggle_meeting,
        last_busy_quit_click: Mutex::new(None),
    });
    refresh_tray_labels(app);
    refresh_original_availability(app);
    Ok(())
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

/// Update dynamic system tray menu labels to match active dictation, meeting, and walkthrough state.
pub fn refresh_tray_labels(app: &AppHandle) {
    let Some(handles) = app.try_state::<TrayMenuHandles>() else {
        return;
    };
    let Some(ctrl) = app.try_state::<Arc<AppController>>() else {
        return;
    };

    let rec_label = match ctrl.get_dictation_state() {
        DictationState::Recording => "Stop Recording",
        DictationState::Transcribing | DictationState::CleaningUp | DictationState::Pasting => {
            "Processing Dictation..."
        }
        DictationState::Idle => "Start Recording",
    };
    let _ = handles.toggle_rec.set_text(rec_label);

    let wt_active = ctrl
        .list_walkthroughs()
        .iter()
        .any(|w| w.status == "capturing" || w.status == "paused");
    let writing = ctrl.walkthrough_writing();
    let wt_label = if wt_active {
        "Finish Walkthrough"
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
        .set_enabled(writing.is_none() || wt_active);

    let meeting_label = if ctrl.meeting_engine().active_meeting_id().is_some() {
        "End Meeting"
    } else {
        "Start Meeting"
    };
    let _ = handles.toggle_meeting.set_text(meeting_label);
    let _ = handles
        .dashboard
        .set_enabled(ctrl.meeting_engine().is_active());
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
            if let Some(ctrl) = controller {
                // Starting capture may create an overlay on the main thread.
                let ctrl = Arc::clone(ctrl.inner());
                let app_clone = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let result = match ctrl.get_dictation_state() {
                        DictationState::Idle => ctrl.start_dictation().map(|_| ()),
                        DictationState::Recording => ctrl.stop_dictation().map(|_| ()),
                        _ => return,
                    };
                    if let Err(err) = result {
                        warn!("Tray toggle recording failed: {err}");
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
                let toggle = item_id == MENU_START_WALKTHROUGH;
                tauri::async_runtime::spawn_blocking(move || {
                    let result = if toggle {
                        ctrl.toggle_walkthrough()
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
            if let Some(ctrl) = controller {
                let ctrl_clone = Arc::clone(ctrl.inner());
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(active_id) = ctrl_clone.meeting_engine().active_meeting_id() {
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
                            .start_meeting("Live Meeting".to_owned(), false)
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
        MENU_QUIT => {
            if let Some(ctrl) = controller {
                let busy = ctrl.busy_reasons();
                if !busy.is_empty() {
                    let confirmed = app.try_state::<TrayMenuHandles>().is_some_and(|handles| {
                        let mut guard = handles
                            .last_busy_quit_click
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let within_window =
                            guard.is_some_and(|t| t.elapsed() <= BUSY_QUIT_CONFIRM_WINDOW);
                        if within_window {
                            *guard = None;
                            true
                        } else {
                            *guard = Some(Instant::now());
                            false
                        }
                    });
                    if !confirmed {
                        let summary = busy.join(", ");
                        warn!(reasons = %summary, "Quit requested while busy; prompting confirmation");
                        let _ = show_main_window(app);
                        let _ = app.emit(
                            "openwhisper://tray-action",
                            serde_json::json!({
                                "action": "confirm_quit",
                                "reasons": busy,
                            }),
                        );
                        ctrl.emit_ui_event(
                            "toast",
                            serde_json::json!({
                                "message": format!("Work in progress ({summary}). Click Quit again within 10s to force exit."),
                                "tone": "warning",
                            }),
                        );
                        return;
                    }
                }
                info!("Quit requested from system tray");
                let _ = ctrl.shutdown();
            } else {
                info!("Quit requested from system tray");
            }
            app.exit(0);
        }
        other => {
            warn!(menu_id = other, "Unhandled tray menu action");
        }
    }
}
