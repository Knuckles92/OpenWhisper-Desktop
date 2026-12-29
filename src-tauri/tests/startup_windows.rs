//! Build ui, then run with --features tauri/custom-protocol --test startup_windows -- --ignored.
//! Isolated settings, fake speech and audio. No global hotkeys or device access.
#![cfg(windows)]

mod common;

use openwhisper_app_lib::{controller::UiAppSettingsPatch, ipc, startup, windows};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use tauri::Manager;

#[tauri::command]
fn sample_startup(tx: tauri::State<'_, mpsc::Sender<Vec<f64>>>, timings: Vec<f64>) {
    let _ = tx.send(timings);
}

#[test]
#[ignore = "interactive"]
fn launch_to_quick_record() {
    assert!(
        !tauri::is_dev(),
        "build ui and enable tauri/custom-protocol"
    );
    let test = common::build_harness(vec![]);
    test.controller
        .update_settings(UiAppSettingsPatch {
            record_toggle_hotkey: Some("F8".into()),
            theme_mode: Some("light".into()),
            ..Default::default()
        })
        .unwrap();
    let (tx, rx) = mpsc::channel::<Vec<f64>>();
    let log_dir = test.controller.paths().log_dir.clone();
    let diagnostics = ow_platform::diagnostics::Diagnostics::start(log_dir.clone());
    let journal = log_dir.join(ow_platform::diagnostics::METRICS_NAME);
    let mut profiler = ow_platform::diagnostics::StartupProfiler::default();
    let start = Instant::now();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows[0].focus = false;
    let launch = startup::Startup::begin(&mut context, &test.controller.core_settings_snapshot());
    launch.loading();
    let app = tauri::Builder::default()
        .any_thread()
        .manage(tx)
        .manage(Arc::new(test.controller))
        .manage(Mutex::new(windows::MainWindowLayout::default()))
        .invoke_handler(tauri::generate_handler![
            sample_startup,
            startup::main_interface_ready,
            ipc::list_audio_devices,
            ipc::list_speech_models,
            ipc::get_remote_status,
            ipc::list_upload_jobs,
            ipc::get_desktop_state,
            ipc::get_app_info,
            ipc::get_dictation_state,
            ipc::get_runtime_status,
            ipc::get_settings,
            ipc::get_core_settings,
            ipc::query_history,
            ipc::window_set_layout_mode,
        ])
        .on_page_load(move |webview, payload| {
            if webview.label() != "main"
                || !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
            {
                return;
            }
            eprintln!("main page {:?}", start.elapsed());
            webview
                .eval(
                    r#"
                function sample() {
                    const nav = performance.getEntriesByType('navigation')[0];
                    window.__TAURI_INTERNALS__.invoke('sample_startup', { timings: [
                        nav.responseStart, nav.domInteractive, nav.loadEventEnd,
                        performance.getEntriesByName("first-contentful-paint")[0]?.startTime || 0,
                        performance.now()
                    ]});
                }
                function check() {
                    const key = document.querySelector('#successButton:enabled kbd');
                    if (key?.textContent === 'F8' && document.querySelector('#dropZone') &&
                        document.documentElement.dataset.theme === 'light' && !document.hidden)
                        requestAnimationFrame(sample);
                    else requestAnimationFrame(check);
                }
                requestAnimationFrame(check);
            "#,
                )
                .unwrap();
        })
        .setup(move |app| {
            eprintln!("setup {:?}", start.elapsed());
            launch.creating_interface();
            assert!(!app.get_webview_window("main").unwrap().is_visible()?);
            windows::measure_main_window(app.handle(), &mut profiler, &diagnostics);
            windows::prepare_overlay(app.handle())?;
            launch.starting_services();
            launch.track(app.handle(), profiler, diagnostics.clone());
            eprintln!("setup complete {:?}", start.elapsed());
            let handle = app.handle().clone();
            thread::spawn(move || {
                let timings = rx.recv_timeout(Duration::from_secs(45));
                let main = handle.get_webview_window("main").unwrap();
                eprintln!("Quick Record {:?}, web ms {:?}", start.elapsed(), timings);
                let ready = timings.is_ok() && main.is_visible().unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    if ow_platform::diagnostics::read_bounded_json(&journal)
                        .is_some_and(|record| record["startup_to_ready_s"].is_array())
                    {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                // A late or duplicate callback must not undo a user's tray action.
                let hidden = windows::hide_main_window(&handle);
                startup::main_interface_ready(main.clone(), startup::Phase::Mounted);
                startup::main_interface_ready(main.clone(), startup::Phase::Painted);
                let stayed_hidden = hidden && !main.is_visible().unwrap_or(true);
                let persisted = diagnostics.close();
                eprintln!("diagnostics persisted {persisted}");
                handle.exit(i32::from(!ready || !stayed_hidden || !persisted));
            });
            Ok(())
        })
        .build(context)
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
    let metrics = ow_platform::diagnostics::read_bounded_json(
        &log_dir.join(ow_platform::diagnostics::METRICS_NAME),
    )
    .unwrap();
    eprintln!("startup metrics {metrics}");
    let window = metrics["startup_to_window_s"].as_array().unwrap();
    let ready = metrics["startup_to_ready_s"].as_array().unwrap();
    assert_eq!(window.len(), 1);
    assert_eq!(ready.len(), 1);
    assert!(ready[0].as_f64().unwrap() >= window[0].as_f64().unwrap());
}
