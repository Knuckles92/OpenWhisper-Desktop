//! Check the real overlay's corners against plain white and black backdrops.
//! Build the UI first, then run with
//! --features tauri/custom-protocol --test overlay_corners -- --ignored --nocapture
//! Set OW_CORNER_FRAMES to a folder to keep each capture as a PPM file.
#![cfg(windows)]

mod common;

use openwhisper_app_lib::{
    controller::{EventEmitter, UiAppSettingsPatch},
    ipc::{self, TauriEventEmitter},
    windows,
};
use ow_platform::capture::{CaptureRect, CapturedFrame, ScreenCapturePort, WindowsScreenCapture};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const LOOKS: [&str; 11] = [
    "bars",
    "ribbon",
    "mirror_wave",
    "aurora",
    "pulse",
    "dots",
    "bait_ball",
    "real_fish",
    "glow",
    "fizz",
    "classic",
];
const MARGIN: i32 = 24;

/// Keep the native band on screen until a test case is done with it.
static HOLD_PAINT: AtomicBool = AtomicBool::new(false);

#[tauri::command]
async fn overlay_painted(window: WebviewWindow, generation: u32) -> Result<(), String> {
    while HOLD_PAINT.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ipc::overlay_painted(window, generation)
}

fn wait(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn native_visible(window: &WebviewWindow) -> bool {
    let (tx, rx) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(openwhisper_app_lib::overlay::startup_visible());
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap()
}

fn until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "No {what}");
        wait(15);
    }
}

struct Stage {
    overlay: WebviewWindow,
    backdrop: WebviewWindow,
    capture: WindowsScreenCapture,
    folder: Option<PathBuf>,
    failures: Vec<String>,
}

impl Stage {
    /// Capture only the overlay and the plain test window behind it.
    fn check(&mut self, name: &str) {
        let screen = self.overlay.current_monitor().unwrap().unwrap();
        let main = self.overlay.primary_monitor().unwrap().unwrap();
        assert_ne!(screen.position(), main.position());
        let origin = self.overlay.inner_position().unwrap();
        let size = self.overlay.inner_size().unwrap();
        let area = CaptureRect::new(
            origin.x - MARGIN,
            origin.y - MARGIN,
            size.width + 2 * MARGIN as u32,
            size.height + 2 * MARGIN as u32,
        );
        for window in self.capture.list_windows().unwrap() {
            if window.is_visible && window.title == "RustyWhisper recording" {
                let _ = self
                    .capture
                    .exclude_window_from_capture(window.handle, false);
            }
        }
        for (shade, color) in [("white", "#ffffff"), ("black", "#000000")] {
            self.backdrop
                .eval(format!(
                    "document.documentElement.style.background='{color}'"
                ))
                .unwrap();
            wait(120);
            let frame = self.capture.grab_region(area).unwrap();
            let case = format!("{name}-{shade}");
            if let Some(folder) = &self.folder {
                let mut ppm = format!("P6 {} {} 255\n", frame.width, frame.height).into_bytes();
                for pixel in frame.rgba.as_chunks::<4>().0 {
                    ppm.extend_from_slice(&pixel[..3]);
                }
                std::fs::write(folder.join(format!("{case}.ppm")), ppm).unwrap();
            }
            let scale = self.overlay.scale_factor().unwrap();
            let expected = if shade == "white" { 255 } else { 0 };
            let (count, worst) = stray_pixels(&frame, 12. * scale, expected);
            eprintln!("{case}: {count} stray pixels, largest difference {worst}");
            if count > 0 {
                self.failures.push(format!("{case}: {count} ({worst})"));
            }
        }
    }
}

/// Count pixels outside the pill's rounded outline that aren't the backdrop.
fn stray_pixels(frame: &CapturedFrame, radius: f64, expected: u8) -> (usize, u8) {
    let margin = f64::from(MARGIN);
    let (right, bottom) = (
        f64::from(frame.width) - margin,
        f64::from(frame.height) - margin,
    );
    let (mut count, mut worst) = (0, 0);
    for y in 0..frame.height {
        for x in 0..frame.width {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let dx = (margin + radius - px).max(px - right + radius).max(0.);
            let dy = (margin + radius - py).max(py - bottom + radius).max(0.);
            // Leave one pixel for the smoothed edge itself.
            if dx.hypot(dy) <= radius + 1. {
                continue;
            }
            let pixel = frame.pixel_at(x, y).unwrap();
            let off = pixel[..3].iter().map(|c| c.abs_diff(expected)).max();
            let off = off.unwrap_or(0);
            if off > 3 {
                count += 1;
                worst = worst.max(off);
            }
        }
    }
    (count, worst)
}

fn exercise(main: &WebviewWindow, emitter: &TauriEventEmitter) {
    let app = main.app_handle();
    main.hide().unwrap();
    let overlay = app.get_webview_window("overlay").unwrap();
    overlay.set_content_protected(false).unwrap();
    // Stay off the main monitor, where someone may be working.
    let primary = main.primary_monitor().unwrap().unwrap();
    let monitors = main.available_monitors().unwrap();
    let second = monitors
        .iter()
        .find(|m| m.position() != primary.position())
        .expect("This check only runs on a second monitor");
    let work = second.work_area();
    let at = tauri::PhysicalPosition::new(work.position.x + 60, work.position.y + 60);
    let backdrop = WebviewWindowBuilder::new(
        app,
        "backdrop",
        WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("RustyWhisper corner test")
    .decorations(false)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focusable(false)
    .focused(false)
    .visible(false)
    .build()
    .unwrap();
    windows::apply_overlay_non_activating(&backdrop);
    backdrop
        .set_position(tauri::PhysicalPosition::new(at.x - 40, at.y - 40))
        .unwrap();
    backdrop
        .set_size(tauri::PhysicalSize::new(
            work.size.width.min(700),
            work.size.height.min(700),
        ))
        .unwrap();
    backdrop.show().unwrap();
    let folder = std::env::var_os("OW_CORNER_FRAMES").map(PathBuf::from);
    if let Some(folder) = &folder {
        std::fs::create_dir_all(folder).unwrap();
    }
    let mut stage = Stage {
        overlay: overlay.clone(),
        backdrop,
        capture: WindowsScreenCapture::new(),
        folder,
        failures: vec![],
    };
    // A hidden overlay opens at the pointer, which may be on the main monitor.
    // One that is already showing keeps its place.
    overlay.set_position(at).unwrap();
    let handle = overlay.hwnd().unwrap().0 as isize;
    ow_platform::windows_ext::set_overlay_visible(handle, true).unwrap();
    assert!(overlay.is_visible().unwrap());
    assert_eq!(
        overlay.current_monitor().unwrap().unwrap().position(),
        second.position()
    );
    // Let the first navigation finish, so later handoffs are quick.
    emitter.emit("overlay:state", json!({"state":"Recording","look":"bars"}));
    wait(400);
    until("first handoff", || !native_visible(&overlay));

    let show = |state: Value, native: bool| {
        HOLD_PAINT.store(native, Ordering::Release);
        emitter.emit("overlay:state", state);
        if native {
            until("native band", || native_visible(&overlay));
        } else {
            wait(150);
            until("handoff", || !native_visible(&overlay));
        }
        emitter.emit("audio:level", json!({"source":"mic","level":0.8}));
        // The opening edge flash runs along the outline for 0.6 seconds.
        wait(700);
    };
    for look in LOOKS {
        show(json!({"state":"Recording","look":look}), true);
        stage.check(&format!("native-{look}"));
        HOLD_PAINT.store(false, Ordering::Release);
        until("handoff", || !native_visible(&overlay));
        wait(100);
        stage.check(&format!("web-{look}"));
    }
    emitter.emit("dictation:preview", json!({"text":"A few live words"}));
    wait(300);
    stage.check("web-preview");
    for (name, state) in [
        ("command", json!({"state":"CommandMode","look":"bars"})),
        (
            "processing",
            json!({"state":"Processing","processingStage":"transcribing"}),
        ),
        ("cleaning", json!({"state":"CleaningUp"})),
        (
            "error",
            json!({"state":"Error","errorMessage":"Test error"}),
        ),
    ] {
        show(state, false);
        stage.check(&format!("web-{name}"));
    }
    emitter.emit("overlay:state", json!({"state":"Hidden"}));
    assert!(
        stage.failures.is_empty(),
        "Pixels outside the pill:\n{}",
        stage.failures.join("\n")
    );
}

#[test]
#[ignore = "interactive"]
fn dark_overlay_corners_are_clean() {
    assert!(
        !tauri::is_dev(),
        "build ui and enable tauri/custom-protocol"
    );
    let mut context = tauri::generate_context!();
    // Use a separate WebView2 profile from an installed copy.
    context.config_mut().identifier = "com.openwhisper.corner-test".into();
    let window = &mut context.config_mut().app.windows[0];
    window.title = "RustyWhisper corner test".into();
    window.focus = false;
    window.visible = false;
    let test = common::build_harness(vec![]);
    test.controller
        .update_settings(UiAppSettingsPatch {
            theme_mode: Some("dark".into()),
            ..Default::default()
        })
        .unwrap();
    let app = tauri::Builder::default()
        .any_thread()
        .manage(Arc::new(test.controller))
        .invoke_handler(tauri::generate_handler![
            ipc::get_settings,
            ipc::get_core_settings,
            ipc::get_overlay_state,
            overlay_painted,
            ipc::resize_overlay
        ])
        .setup(|app| {
            let emitter = TauriEventEmitter::new(app.handle().clone());
            windows::prepare_overlay(app.handle())?;
            let main = app.get_webview_window("main").unwrap();
            let handle = app.handle().clone();
            thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    exercise(&main, &emitter);
                }));
                handle.exit(i32::from(result.is_err()));
            });
            Ok(())
        })
        .build(context)
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}
