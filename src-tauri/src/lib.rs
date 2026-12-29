//! OpenWhisper desktop shell (Tauri v2 composition root).
//!
//! Strictly a thin composition root wiring the 10 workspace `ow-*` crates to `ui/` over
//! typed IPC, system tray, global hotkeys, background servers, and secondary window management
//! with zero `unsafe` code.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod bootstrap;
pub mod call_watch;
pub mod consent;
pub mod controller;
pub mod controller_hooks;
pub mod controller_host;
pub mod controller_paired_records;
pub mod controller_phase8;
pub mod controller_plugins;
pub mod controller_storage;
mod host_ai;
pub mod hotkeys_runtime;
pub mod ipc;
pub mod live_windows;
pub mod log_review;
pub mod logging;
pub mod mcp_app_tools;
pub mod meeting_runtime;
pub mod meeting_setup;
#[cfg(target_os = "linux")]
mod omarchy;
pub mod overlay;
pub mod phase8_dtos;
mod reader_window;
pub mod remote_ai;
mod remote_models;
pub mod runtime_discovery;
mod scratchpad;
pub mod servers;
pub mod snap_windows;
mod speakers;
pub mod speech_router;
pub mod startup;
mod stats_window;
mod text_endpoints;
pub mod tray;
pub mod windows;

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
        eprintln!("OpenWhisper could not open this invite. {err}");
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
                let message = format!("OpenWhisper could not start update recovery. {err}");
                warn!("{message}");
                ow_platform::updater::windows_reporter::show_update_error(&message);
                return;
            }
        }
        match ow_platform::updater::windows_gate::desktop() {
            Ok(handles) => Some(handles),
            Err(err) => {
                let message = format!("OpenWhisper cannot start during installation. {err}");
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
                "OpenWhisper is already running for this data directory; exiting secondary launch"
            );
            return;
        }
        Err(err) => {
            error!("OpenWhisper startup bootstrap failed: {err}");
            panic!("OpenWhisper startup bootstrap failed: {err}");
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
    let app = tauri::Builder::default()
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

            #[cfg(windows)]
            if controller.get_settings().overlay_look != "hidden"
                && let Err(err) = windows::prepare_overlay(app.handle())
            {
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
        .invoke_handler(tauri::generate_handler![
            startup::main_interface_ready,
            ipc::get_desktop_state,
            ipc::get_app_info,
            ipc::get_settings,
            ipc::get_desktop_palette,
            ipc::get_overlay_state,
            ipc::overlay_painted,
            ipc::resize_overlay,
            ipc::update_settings,
            ipc::get_core_settings,
            ipc::patch_core_settings,
            ipc::list_cleanup_profiles,
            ipc::save_cleanup_profile,
            ipc::delete_cleanup_profile,
            ipc::select_cleanup_profile,
            ipc::list_transforms,
            ipc::save_transform,
            ipc::delete_transform,
            ipc::reset_settings,
            ipc::read_logs,
            ipc::get_call_card,
            ipc::answer_call_card,
            ipc::list_call_apps,
            ipc::set_call_app_rule,
            ipc::get_save_folders,
            ipc::set_save_folder,
            ipc::pick_folder,
            ipc::get_host_storage,
            ipc::get_host_folders,
            ipc::open_host_folder,
            ipc::clean_host_temporary_files,
            ipc::recover_host_records,
            ipc::set_host_folder,
            ipc::get_plugins,
            ipc::add_plugin,
            ipc::add_plugin_from_github,
            ipc::change_plugin,
            ipc::disable_plugins,
            ipc::get_remote_jobs,
            ipc::test_meeting_connection,
            ipc::remote_engine_request,
            ipc::remote_model_request,
            ipc::get_host_stats,
            ipc::get_host_telemetry,
            ipc::get_usage,
            ipc::reset_usage,
            ipc::reset_host_stats,
            ipc::get_paired_host_stats,
            ipc::open_remote_invite,
            ipc::get_remote_invite,
            ipc::close_remote_invite,
            ipc::read_remote_invite,
            ipc::accept_remote_invite,
            ipc::take_startup_invite,
            ipc::move_remote_job,
            ipc::move_remote_routes,
            ipc::cancel_remote_pair_code,
            ipc::rename_remote_computer,
            ipc::delete_host_storage,
            log_review::begin_log_review,
            log_review::update_log_review,
            log_review::finish_log_review,
            log_review::reveal_log_export,
            ipc::open_meeting_folder,
            ipc::play_meeting_audio,
            ipc::open_logs_folder,
            ipc::get_dictation_state,
            ipc::start_dictation,
            ipc::recording_profile,
            ipc::start_profile_dictation,
            ipc::restyle_dictation,
            ipc::try_cleanup_profile,
            ipc::stop_dictation,
            ipc::cancel_dictation,
            ipc::copy_last_raw_dictation,
            ipc::list_audio_devices,
            ipc::list_speech_models,
            ipc::open_models_folder,
            ipc::speech_endpoint_choices,
            ipc::list_speech_server_models,
            ipc::pick_speech_model_file,
            ipc::discover_speech_models,
            ipc::list_hub_speech_models,
            ipc::download_hub_speech_model,
            ipc::cancel_hub_speech_download,
            ipc::dismiss_speech_models,
            ipc::inspect_custom_speech_model,
            ipc::list_custom_speech_models,
            ipc::register_custom_speech_model,
            ipc::forget_custom_speech_model,
            ipc::get_runtime_status,
            ipc::reload_runtime,
            ipc::retry_recording,
            ipc::retranscribe_recording,
            ipc::query_history,
            ipc::search_history,
            ipc::get_history_entry,
            ipc::update_history_entry,
            ipc::retitle_history_entry,
            ipc::annotate_history_entry,
            ipc::record_annotation,
            ipc::open_record_reference,
            ipc::delete_history_entry,
            ipc::clear_local_history,
            ipc::recording_retry_queue,
            ipc::keep_failed_recording,
            ipc::open_recordings_folder,
            ipc::export_history,
            ipc::save_history_export,
            ipc::save_scratchpad_entry,
            scratchpad::read_scratchpad,
            scratchpad::edit_scratchpad,
            scratchpad::take_scratchpad_input,
            scratchpad::transform_scratchpad,
            ipc::get_stats_summary,
            ipc::list_dictionary,
            ipc::keep_dictionary_corrections,
            ipc::undo_dictionary_correction,
            ipc::dictionary_spelling_rules,
            ipc::upsert_dictionary_entry,
            ipc::upsert_dictionary,
            ipc::set_dictionary_starred,
            ipc::delete_dictionary_entry,
            ipc::delete_dictionary,
            ipc::list_snippets,
            ipc::snippet_hints,
            ipc::upsert_snippet_entry,
            ipc::upsert_snippet,
            ipc::delete_snippet_entry,
            ipc::delete_snippet,
            ipc::list_app_styles,
            ipc::upsert_app_style,
            ipc::delete_app_style,
            ipc::list_cleanup_rules,
            ipc::dictate_cleanup_rule,
            ipc::stop_cleanup_rule,
            ipc::polish_cleanup_rule,
            ipc::upsert_cleanup_rule,
            ipc::delete_cleanup_rule,
            ipc::recording_meeting_id,
            ipc::get_mode_recordings,
            ipc::list_meetings,
            ipc::get_meeting_detail,
            ipc::annotate_meeting,
            ipc::get_meeting,
            ipc::open_meeting_setup,
            ipc::inspect_meeting_setup,
            ipc::check_meeting_audio,
            ipc::close_meeting_setup,
            ipc::start_meeting,
            ipc::stop_meeting,
            ipc::skip_meeting_finalization,
            ipc::end_meeting,
            ipc::list_walkthroughs,
            ipc::walkthrough_annotation,
            ipc::open_walkthrough_reference,
            ipc::get_walkthrough_detail,
            ipc::get_walkthrough_preview,
            ipc::get_walkthrough_writeup_screenshots,
            ipc::get_walkthrough_screenshot,
            ipc::copy_walkthrough_screenshot,
            ipc::start_walkthrough,
            ipc::walkthrough_draft,
            ipc::stop_walkthrough,
            ipc::finish_walkthrough,
            ipc::update_walkthrough,
            ipc::set_walkthrough_review_dirty,
            ipc::export_walkthrough,
            ipc::get_walkthrough_ready,
            ipc::resize_walkthrough_ready,
            ipc::dismiss_walkthrough_ready,
            ipc::copy_walkthrough_reference,
            ipc::drag_walkthrough_document,
            ipc::walkthrough_send_options,
            ipc::walkthrough_send_threads,
            ipc::send_walkthrough_to_agent,
            ipc::open_walkthrough_document,
            ipc::copy_walkthrough,
            ipc::list_upload_jobs,
            ipc::list_uploads,
            ipc::enqueue_upload_files,
            ipc::enqueue_upload,
            ipc::remove_upload_job,
            ipc::create_backup,
            ipc::get_backup_status,
            ipc::set_backup_schedule,
            ipc::save_backup_archive,
            ipc::inspect_backup,
            ipc::stage_restore,
            ipc::stage_backup_restore,
            ipc::inspect_openwhisper_import,
            ipc::import_openwhisper_data,
            ipc::check_for_updates,
            ipc::get_remote_status,
            ipc::get_remote_tailnet_status,
            ipc::open_tailscale_download,
            ipc::open_full_edition_download,
            ipc::scan_remote_hosts,
            ipc::get_diagnostics,
            ipc::show_window,
            ipc::hide_window,
            // Main window frameless chrome & layout geometry controls (7)
            ipc::window_minimize,
            ipc::window_toggle_maximize,
            ipc::window_is_maximized,
            ipc::window_close,
            ipc::updated_app_needs_restart,
            ipc::sync_tray,
            ipc::mac_access,
            ipc::mac_access_trusted,
            ipc::restart_updated_app,
            ipc::window_hide_to_tray,
            ipc::window_start_dragging,
            ipc::window_set_layout_mode,
            // Phase 7 production runtime IPC commands (18)
            ipc::list_api_key_status,
            ipc::set_api_key,
            ipc::delete_api_key,
            ipc::verify_api_key,
            ipc::fast_judge_options,
            ipc::verify_fast_judge,
            ipc::list_text_endpoints,
            ipc::save_text_endpoint,
            ipc::delete_text_endpoint,
            ipc::detect_local_text_servers,
            ipc::list_cleanup_providers,
            ipc::list_cleanup_models,
            ipc::list_components,
            ipc::download_profiles,
            ipc::open_download_link,
            ipc::get_speaker_setup,
            ipc::install_speaker_model,
            ipc::download_component,
            ipc::remove_component,
            ipc::cancel_component_download,
            ipc::adopt_existing_models,
            ipc::dismiss_gpu_crash_offer,
            ipc::audio_playback_play,
            ipc::audio_playback_pause,
            ipc::audio_playback_seek,
            ipc::audio_playback_stop,
            ipc::audio_playback_state,
            ipc::respond_consent,
            ipc::get_server_statuses,
            ipc::mcp_connections,
            ipc::clear_mcp_subscriptions,
            ipc::preview_mcp_setup,
            ipc::copy_mcp_setup,
            ipc::get_meeting_agent_access,
            ipc::configure_meeting_agent,
            ipc::set_server_enabled,
            ipc::open_meeting_dashboard,
            // Phase 8 production IPC commands (44)
            ipc::get_app_breakdown_stats,
            ipc::start_mic_test,
            ipc::stop_mic_test,
            ipc::set_hotkey_capture,
            ipc::check_record_shortcut,
            ipc::cancel_record_check,
            ipc::detect_hotkey_conflicts,
            ipc::set_binding_hotkey,
            ipc::pick_upload_files,
            ipc::probe_upload_file,
            ipc::action_library,
            ipc::voice_routing_status,
            ipc::pick_action_program,
            ipc::set_action_enabled,
            ipc::save_action_edit,
            ipc::try_action_edit,
            ipc::reserve_action_trial,
            ipc::cancel_action_trial,
            ipc::action_signing_secret,
            ipc::list_automation_actions,
            ipc::upsert_automation_action,
            ipc::delete_automation_action,
            ipc::test_automation_action,
            ipc::get_hooks,
            ipc::hook_needs_https,
            ipc::save_hook,
            ipc::delete_hook,
            ipc::test_hook,
            ipc::webhook_secret,
            ipc::request_remote_pair,
            ipc::confirm_remote_pair,
            ipc::forget_remote_host,
            ipc::resolve_pairing_save,
            ipc::set_remote_host_mode,
            ipc::generate_remote_pair_code,
            ipc::respond_remote_pair_approval,
            ipc::revoke_remote_client,
            ipc::grant_remote_session,
            ipc::revoke_remote_session,
            ipc::list_peer_history,
            ipc::list_paired_records,
            ipc::get_paired_meeting,
            ipc::checkout_paired_meeting,
            ipc::play_paired_record,
            ipc::delete_paired_record,
            ipc::transfer_remote_records,
            ipc::bring_back_remote_dictations,
            snap_windows::request_meeting_snap,
            snap_windows::list_meeting_screenshots,
            snap_windows::read_meeting_screenshot,
            snap_windows::save_meeting_screenshot_as,
            snap_windows::request_walkthrough_snap,
            live_windows::get_live_drawing,
            live_windows::flight::walkthrough_flight_target,
            live_windows::live_redaction_backdrop,
            live_windows::live_drawing_action,
            snap_windows::get_snap_frame,
            snap_windows::snap_ready,
            snap_windows::choose_snap_screen,
            snap_windows::close_snap,
            snap_windows::cancel_snap_countdown,
            ipc::capture_walkthrough_shot,
            ipc::edit_walkthrough_board,
            ipc::save_walkthrough_shot_markup,
            ipc::pause_walkthrough,
            ipc::hold_walkthrough_note,
            ipc::cancel_walkthrough,
            ipc::delete_walkthrough,
            ipc::walkthrough_retention,
            ipc::set_walkthrough_retention,
            ipc::edit_walkthrough_prompt,
            ipc::walkthrough_styles,
            ipc::get_walkthrough_writing,
            ipc::cancel_walkthrough_writeup,
            ipc::generate_walkthrough_writeup,
            ipc::pause_meeting,
            ipc::resume_meeting,
            ipc::set_meeting_insights_enabled,
            ipc::update_meeting,
            ipc::delete_meeting,
            ipc::clear_past_meetings,
            ipc::export_past_meetings,
            ipc::export_meeting_collection,
            ipc::cancel_meeting_export,
            ipc::export_meeting,
            reader_window::open_reader_window,
            reader_window::read_reader_window,
            stats_window::open_stats_window,
            stats_window::navigate_from_stats,
            ipc::save_reader_document,
            ipc::generate_meeting_report,
            ipc::rerun_meeting_step,
            ipc::ask_meeting_question,
            ipc::list_recoverable_meetings,
            ipc::resolve_recoverable_meeting,
            ipc::list_installed_agents,
            ipc::meeting_agent_levels,
            ipc::cleanup_thinking_levels,
            ipc::apply_cleanup_runner,
            ipc::download_and_apply_update,
            ipc::cancel_app_update,
            ipc::update_release_page,
            ipc::app_update_progress,
        ])
        .build(context)
        .expect("error while building OpenWhisper Tauri application");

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
