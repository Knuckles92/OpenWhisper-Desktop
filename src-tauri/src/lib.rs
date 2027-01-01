//! OpenWhisper desktop shell (Tauri v2 composition root).
//!
//! Strictly a thin composition root wiring the 10 workspace `ow-*` crates to `ui/` over
//! typed IPC, system tray, global hotkeys, background servers, and secondary window management
//! with zero `unsafe` code.

#![forbid(unsafe_code)]

#[macro_use]
mod commands;

#[cfg(feature = "bindings")]
pub mod bindings;
pub mod hotkeys_runtime {
    pub use ow_app::hotkeys_runtime::*;
}
pub mod ipc;
pub mod live_windows;
pub mod log_review;
#[cfg(target_os = "linux")]
mod omarchy;
pub mod overlay;
mod reader_window;
mod scratchpad;
pub mod snap_windows;
pub mod startup;
mod stats_window;
pub mod tray;
pub mod windows;

pub use ow_app::{
    adapters, bootstrap, call_watch, consent, controller, controller_hooks, controller_host,
    controller_paired_records, controller_plugins, controller_storage, logging, mcp_app_tools,
    meeting_runtime, meeting_setup, phase8_dtos, remote_ai, runtime_discovery, servers,
    speech_router, text_endpoints,
};

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ow_core::{AppInfo, AppPaths};
use ow_db::Database;
use ow_platform::diagnostics::{Diagnostics, StartupProfiler};
use ow_platform::updater::{
    DEFAULT_APP_ID, HealthRequest, JournalContext, run_health_readiness_gate,
};
use ow_remote::invite::{InviteInbox, InviteLink};
use serde_json::json;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tracing::{error, info, warn};

use crate::bootstrap::{
    BootstrapError, BootstrapOptions, maybe_run_update_health, run_bootstrap_with_invite,
};
use crate::controller::AppController;
use crate::ipc::TauriEventEmitter;
use crate::windows::{MAIN_WINDOW_LABEL, show_main_window};

/// Tracks whether the desktop system tray initialized successfully so `CloseRequested`
/// never traps the user by hiding the main window with no tray icon available.
struct TrayAvailability(AtomicBool);

static LAST_MAIN_WINDOW_MAXIMIZED: AtomicBool = AtomicBool::new(false);

/// Run the `--health-check` updater readiness gate if requested on the command line
/// (`a16-health-database`). Returns `Some(exit_code)` when handled so callers can exit cleanly.
pub fn maybe_run_health_check_cli(args: &[String]) -> Option<i32> {
    match HealthRequest::parse(args) {
        Ok(Some(req)) => {
            let paths = AppPaths::resolve_current();
            let install_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| paths.local_app_dir.clone());
            let ctx = JournalContext {
                data_root: paths.data_dir.clone(),
                install_dir,
                app_id: DEFAULT_APP_ID.to_owned(),
            };
            let version = AppInfo::current().version;
            let db_path = paths.database_file();
            match run_health_readiness_gate(
                &ctx,
                &req,
                &version,
                Duration::from_millis(1500),
                move || {
                    Database::open(&db_path)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
            ) {
                Ok(()) => {
                    info!(
                        transaction_id = %req.transaction_id,
                        version = %version,
                        "Updater --health-check readiness gate passed"
                    );
                    Some(0)
                }
                Err(err) => {
                    error!(
                        transaction_id = %req.transaction_id,
                        "Updater --health-check readiness gate failed: {err}"
                    );
                    Some(1)
                }
            }
        }
        Ok(None) => None,
        Err(err) => {
            error!("Invalid --health-check arguments: {err}");
            Some(1)
        }
    }
}

struct TauriAsyncSpawner;

impl ow_app::runtime::AsyncSpawner for TauriAsyncSpawner {
    fn spawn(&self, fut: ow_app::runtime::BoxFuture) {
        tauri::async_runtime::spawn(fut);
    }

    fn spawn_blocking(&self, f: ow_app::runtime::BoxBlocking) {
        tauri::async_runtime::spawn_blocking(f);
    }
}

fn install_tauri_spawner() {
    ow_app::runtime::install_spawner(Arc::new(TauriAsyncSpawner));
}

fn enqueue_invite(handle: &tauri::AppHandle, invite: InviteLink) {
    if handle.state::<InviteInbox>().push(invite) {
        let _ = handle.emit_to(MAIN_WINDOW_LABEL, "remote:invite", ());
    }
}

fn bundled_ui_ready(index: Option<&[u8]>, has_asset: impl Fn(&str) -> bool) -> bool {
    let Some(html) = index.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
        return false;
    };
    let mut script = false;
    let mut style = false;
    for key in html
        .split('"')
        .filter(|value| value.starts_with("/assets/"))
    {
        if !has_asset(key) {
            return false;
        }
        script |= key.ends_with(".js");
        style |= key.ends_with(".css");
    }
    script && style && html.contains("id=\"root\"")
}

/// The builder for every desktop window.
///
/// Tao otherwise registers the process for raw keyboard input while one of its windows is
/// focused, and Windows can then skip the process's own low-level keyboard hook. Shortcuts
/// would go unheard while OpenWhisper is in front. Nothing here reads raw device events.
#[must_use]
pub fn desktop_builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default().device_event_filter(tauri::DeviceEventFilter::Always)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut startup = StartupProfiler::default();
    startup.mark("main_entered");
    // Native release check must finish before any bootstrap, profile access,
    // hotkey registration or window construction.
    let context = tauri::generate_context!();
    let args: Vec<String> = std::env::args().collect();
    let verify_only = args.get(1).is_some_and(|arg| arg == "--verify-bundled-ui");
    // Both Setup and the update helper must reject a desktop without its
    // embedded UI before opening the profile or writing a health token.
    if verify_only || args.iter().any(|arg| arg == "--update-health") {
        let assets = context.assets();
        let index = assets.get(&"index.html".into());
        let valid = bundled_ui_ready(index.as_deref(), |key| {
            assets
                .get(&key.into())
                .is_some_and(|bytes| !bytes.is_empty())
        });
        if verify_only || !valid {
            std::process::exit(i32::from(!valid));
        }
    }
    startup.mark("assets_ready");
    install_tauri_spawner();
    let error_log = logging::init();
    startup.mark("logging_ready");

    // Handle `--update-health --transaction-id <id> --health-token <token>` before GUI bootstrap
    // (`a16-health-database`).
    if let Some(exit_code) = maybe_run_update_health(&args, None, None, None) {
        std::process::exit(exit_code);
    }
    let cli_args: Vec<String> = args.iter().skip(1).cloned().collect();
    if let Some(exit_code) = maybe_run_health_check_cli(&cli_args) {
        std::process::exit(exit_code);
    }

    let initial = InviteLink::from_args(&args).unwrap_or_else(|err| {
        eprintln!("RustyWhisper could not open this invite. {err}");
        std::process::exit(2);
    });
    // The updater's headless health probe above is allowed during an install.
    // Normal launches keep Inno's application marker for the desktop lifetime.
    #[cfg(windows)]
    let _installation = if bootstrap::is_packaged_install(None) {
        match bootstrap::dispatch_windows_recovery(initial.as_ref()) {
            Ok(true) => return,
            Ok(false) => {}
            Err(err) => {
                let message = format!("RustyWhisper could not start update recovery. {err}");
                warn!("{message}");
                ow_platform::updater::windows_reporter::show_update_error(&message);
                return;
            }
        }
        match ow_platform::updater::windows_gate::desktop() {
            Ok(handles) => Some(handles),
            Err(err) => {
                let message = format!("RustyWhisper cannot start during installation. {err}");
                warn!("{message}");
                ow_platform::updater::windows_reporter::show_update_error(&message);
                return;
            }
        }
    } else {
        None
    };
    let bootstrap_ctx = match run_bootstrap_with_invite(
        BootstrapOptions::default(),
        initial.as_ref(),
    ) {
        Ok(ctx) => ctx,
        Err(err @ BootstrapError::InviteDeliveryTimeout) => {
            warn!("{err}");
            std::process::exit(1);
        }
        Err(BootstrapError::AlreadyRunning(instance)) => {
            info!(
                instance = %instance,
                "RustyWhisper is already running for this data directory; exiting secondary launch"
            );
            return;
        }
        Err(err) => {
            error!("RustyWhisper startup bootstrap failed: {err}");
            panic!("RustyWhisper startup bootstrap failed: {err}");
        }
    };

    startup.mark("bootstrap_ready");
    let mut context = context;
    let launch = startup::Startup::begin(&mut context, &bootstrap_ctx.settings);
    // Secondary launches and standalone checks never open a second writer.
    let installed = ow_platform::updater::CodeIdentityTracker::new();
    if let Ok(exe) = std::env::current_exe() {
        installed.remember_launch(&exe);
    }
    let diagnostics = Diagnostics::start(bootstrap_ctx.paths.log_dir.clone());
    let _ = error_log.set(diagnostics.clone());
    let inbox = InviteInbox::default();
    if let Some(invite) = initial {
        inbox.push(invite);
    }
    launch.loading();
    let app = desktop_builder()
        .manage(inbox)
        .manage(installed)
        .manage(reader_window::ReaderWindows::default())
        .manage(Arc::new(log_review::LogDialogs::default()))
        .manage(Arc::new(
            ow_meeting::export::collection::ExportJobs::default(),
        ))
        .setup(move |app| {
            launch.creating_interface();
            // Tauri creates the configured windows immediately before setup.
            // This is native visibility, independent of WebView2 loading React.
            windows::measure_main_window(app.handle(), &mut startup, &diagnostics);
            let emitter = Arc::new(TauriEventEmitter::new(app.handle().clone()));
            let prepare_overlay = controller::overlay_look(&bootstrap_ctx.settings) != "hidden";
            let controller = Arc::new(
                AppController::production(bootstrap_ctx, emitter)
                    .with_diagnostics(diagnostics.clone()),
            );
            startup.mark("application_controller_created");
            app.manage(Arc::clone(&controller));
            app.manage(scratchpad::Inbox::default());
            app.manage(std::sync::Mutex::new(windows::MainWindowLayout::default()));

            // Wire single-instance wake IPC so secondary launches surface & focus the main window
            // (`a01-single-instance-every-platform`).
            let wake_handle = app.handle().clone();
            if !controller.start_single_instance_wake_server(move |cmd| {
                if let Some(ctrl) = wake_handle.try_state::<Arc<AppController>>() {
                    ctrl.hotkey_backend().refresh_keyboard();
                }
                let _ = show_main_window(&wake_handle);
                if cmd != ow_platform::single_instance::WAKE_COMMAND
                    && let Ok(invite) = InviteLink::parse(cmd)
                {
                    enqueue_invite(&wake_handle, invite);
                }
            }) {
                warn!("Single-instance wake IPC listener unavailable");
            }

            if prepare_overlay && let Err(err) = windows::prepare_overlay(app.handle()) {
                warn!("Could not prepare recording overlay, will retry on demand: {err}");
            }

            startup.mark("windows_ready");
            launch.starting_services();
            // Start production global hotkey loop and background speech runtime/model discovery
            // + GPU crash-offer check (only in live desktop launch, never in headless tests).
            #[cfg(target_os = "linux")]
            {
                // Setup runs on GTK's main thread. Connect before the dispatcher
                // starts so an unavailable global hook still has a receiver.
                if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL)
                    && let Ok(native) = window.gtk_window()
                {
                    controller.hotkey_backend().listen_in_window(&native);
                }
                omarchy::install(app.handle(), &controller);
            }
            controller.hotkey_runtime().start(Arc::clone(&controller));
            controller.start_background_runtime_tasks();
            controller.start_call_watch();
            controller.start_hooks();
            controller.start_backup_scheduler();
            controller.resume_sharing();

            let tray_ok = match tray::setup_tray(app.handle()) {
                Ok(()) => true,
                Err(err) => {
                    warn!("System tray initialization failed (continuing without tray): {err}");
                    false
                }
            };
            app.manage(TrayAvailability(AtomicBool::new(tray_ok)));
            startup.mark("services_started");
            launch.track(app.handle(), startup, diagnostics);
            Ok(())
        })
        .on_window_event(|window, event| {
            if reader_window::handle_window_event(window.app_handle(), window.label(), event) {
                return;
            }
            if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                windows::schedule_geometry_save(window.app_handle(), window.label());
            }
            if window.label() == windows::SCRATCHPAD_WINDOW_LABEL
                && matches!(event, WindowEvent::CloseRequested { .. })
            {
                windows::save_window_geometry(window.app_handle(), window.label());
                if let Some(ctrl) = window.try_state::<Arc<AppController>>()
                    && let Err(error) = ctrl.scratchpad.flush(None)
                    && let WindowEvent::CloseRequested { api, .. } = event
                {
                    api.prevent_close();
                    let _ = window.emit_to(window.label(), "scratchpad:error", error.to_string());
                }
            }
            if window.label() != MAIN_WINDOW_LABEL {
                return;
            }
            match event {
                #[cfg(target_os = "linux")]
                WindowEvent::Focused(active) => {
                    if let Some(desktop) = window.app_handle().try_state::<omarchy::Desktop>() {
                        desktop.focus(*active);
                    }
                }
                WindowEvent::Resized(_) => {
                    if let Ok(maximized) = window.is_maximized() {
                        let prev = LAST_MAIN_WINDOW_MAXIMIZED.swap(maximized, Ordering::AcqRel);
                        if prev != maximized {
                            let _ = window.app_handle().emit(
                                "openwhisper://window-maximized",
                                json!({ "maximized": maximized }),
                            );
                        }
                    }
                }
                WindowEvent::CloseRequested { api, .. } => {
                    if let Some(ctrl) = window.app_handle().try_state::<Arc<AppController>>() {
                        let tray_available = window
                            .app_handle()
                            .try_state::<TrayAvailability>()
                            .is_some_and(|t| t.0.load(Ordering::Acquire));
                        if tray_available
                            && ctrl.get_settings().minimize_to_tray
                            && !ctrl.is_shutting_down()
                        {
                            api.prevent_close();
                            startup::user_visibility(window.app_handle());
                            let _ = window.hide();
                        } else if !ctrl.is_shutting_down() {
                            api.prevent_close();
                            windows::request_native_quit(window.app_handle());
                        }
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(with_commands!(tauri::generate_handler))
        .build(context)
        .expect("error while building RustyWhisper Tauri application");

    app.run(|app_handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            for url in urls {
                match InviteLink::from_open_url(&url) {
                    Ok(Some(invite)) => {
                        let _ = show_main_window(app_handle);
                        enqueue_invite(app_handle, invite);
                    }
                    Err(err) => {
                        let _ = show_main_window(app_handle);
                        let _ = app_handle.emit_to(
                            MAIN_WINDOW_LABEL,
                            "toast",
                            json!({"tone":"danger","message":err.to_string()}),
                        );
                    }
                    Ok(None) => {}
                }
            }
        }
        RunEvent::ExitRequested {
            code: None, api, ..
        } if app_handle
            .try_state::<Arc<AppController>>()
            .is_some_and(|ctrl| !ctrl.is_shutting_down()) =>
        {
            api.prevent_exit();
            windows::request_native_quit(app_handle);
        }
        RunEvent::ExitRequested { .. } | RunEvent::Exit => {
            #[cfg(target_os = "linux")]
            if let Some(desktop) = app_handle.try_state::<omarchy::Desktop>() {
                desktop.close();
            }
            if let Some(ctrl) = app_handle.try_state::<Arc<AppController>>() {
                let _ = ctrl.shutdown();
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::bundled_ui_ready;

    #[test]
    fn bundled_ui_readiness_requires_a_root_and_every_referenced_asset() {
        let html = br#"<script src="/assets/app.js"></script><link href="/assets/app.css"><div id="root"></div>"#;
        assert!(bundled_ui_ready(Some(html), |_| true));
        assert!(!bundled_ui_ready(None, |_| true));
        assert!(!bundled_ui_ready(Some(html), |key| key != "/assets/app.js"));
        assert!(!bundled_ui_ready(Some(html), |key| key != "/assets/app.css"));
        assert!(!bundled_ui_ready(Some(br#"<div id="root"></div>"#), |_| {
            true
        }));
        let no_root = br#"<script src="/assets/app.js"></script><link href="/assets/app.css">"#;
        assert!(!bundled_ui_ready(Some(no_root), |_| true));
    }
}
